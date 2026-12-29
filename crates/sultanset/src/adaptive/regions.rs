//! Bounded prefix partitioning. Each node is one contiguous slice in key
//! order. Compare its best leaf with its two optimal subtrees. Discard the
//! tree after pricing: first keys and starting ranks index the flat leaves.
use crate::Error;
use std::ops::Range;

const DEPTH: usize = 6;
const MAX_SPAN: u64 = 65_536;

#[derive(Clone, Copy)]
enum Kind {
    // After the first key, store only the bytes following the common prefix.
    Suffix(usize),
    // The upper bytes never change in either numeric encoding.
    Bitmap(u64),
    Progression(u64),
}

#[derive(Clone, Copy)]
struct Entry {
    rank: usize,
    offset: usize,
    kind: Kind,
}

fn low(key: &[u8]) -> u64 {
    let n = key.len().min(8);
    let mut word = [0; 8];
    word[8 - n..].copy_from_slice(&key[key.len() - n..]);
    u64::from_be_bytes(word)
}

// Return the best encoding and its payload size, excluding the first key.
// A progression is inferred only after checking every term.
fn price(raw: &[u8], width: usize, prefix: usize) -> (Kind, usize) {
    let n = raw.len() / width;
    let tail = width - prefix;
    let list = (Kind::Suffix(tail), (n - 1) * tail);
    if tail > 8 || n < 2 {
        return list;
    }
    let first = low(&raw[..width]);
    let diff = low(&raw[raw.len() - width..]) - first;
    let gaps = (n - 1) as u64;
    // Largest step dividing every displacement. A span of n-1 steps
    // must be full because we have n distinct ordered keys. Otherwise
    // the occupied coordinates may still fit in a small bitmap.
    let mut step = diff;
    for key in raw[width..raw.len() - width].chunks_exact(width) {
        if step == 1 {
            break;
        }
        let mut b = (low(key) - first) % step;
        while b != 0 {
            (step, b) = (b, step % b);
        }
    }
    let span = diff / step;
    if span == gaps {
        return (Kind::Progression(step), 0);
    }
    if span < MAX_SPAN {
        let bytes = span as usize / 8 + 1;
        if bytes < list.1 {
            return (Kind::Bitmap(step), bytes);
        }
    }
    list
}

pub(super) struct Plan {
    entries: Vec<Entry>,
    bytes: usize,
}

impl Plan {
    pub(super) fn search(raw: &[u8], width: usize) -> Result<Self, Error> {
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(1 << DEPTH)
            .map_err(|_| Error::Capacity)?;
        let mut plan = Self { entries, bytes: 0 };
        if !raw.is_empty() {
            plan.visit(raw, width, 0, DEPTH);
        }
        Ok(plan)
    }

    pub(super) fn cost(&self) -> usize {
        // The payload never exceeds the original slice, plus at most 64 entries.
        self.bytes + self.entries.len() * size_of::<Entry>()
    }

    fn visit(&mut self, raw: &[u8], width: usize, rank: usize, depth: usize) {
        let first = &raw[..width];
        let last = &raw[raw.len() - width..];
        let prefix = first.iter().zip(last).take_while(|(a, b)| a == b).count();
        let (kind, extra) = price(raw, width, prefix);
        let start = self.entries.len();
        let offset = self.bytes;
        let base = width + size_of::<Entry>();
        // Every child needs its own complete first key and descriptor.
        if depth > 0 && extra > base {
            let bit = 1u8 << (first[prefix] ^ last[prefix]).ilog2();
            let n = raw.len() / width;
            let (mut lo, mut hi) = (1, n - 1);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if raw[mid * width + prefix] & bit == 0 {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let (left, right) = raw.split_at(lo * width);
            self.visit(left, width, rank, depth - 1);
            self.visit(right, width, rank + lo, depth - 1);
            let children = self.bytes - offset + (self.entries.len() - start) * size_of::<Entry>();
            if children < base + extra {
                return;
            }
            self.entries.truncate(start);
            self.bytes = offset;
        }
        self.entries.push(Entry { rank, offset, kind });
        self.bytes += width + extra;
    }

    pub(super) fn build(self, raw: &[u8], width: usize, spare: usize) -> Result<Regions, Error> {
        let mut entries = Vec::new();
        let mut data = Vec::new();
        entries
            .try_reserve_exact(self.entries.len())
            .map_err(|_| Error::Capacity)?;
        data.try_reserve_exact(self.bytes)
            .map_err(|_| Error::Capacity)?;
        if entries.capacity() * size_of::<Entry>() > spare.saturating_sub(data.capacity())
            || data.capacity() > spare
        {
            return Err(Error::Capacity);
        }
        let len = raw.len() / width;
        for (i, &entry) in self.entries.iter().enumerate() {
            let end = self.entries.get(i + 1).map_or(len, |e| e.rank);
            let stop = self.entries.get(i + 1).map_or(self.bytes, |e| e.offset);
            let group = &raw[entry.rank * width..end * width];
            let first = &group[..width];
            entries.push(entry);
            data.extend_from_slice(first);
            match entry.kind {
                Kind::Suffix(tail) => {
                    for key in group[width..].chunks_exact(width) {
                        data.extend_from_slice(&key[width - tail..]);
                    }
                }
                Kind::Bitmap(step) => {
                    let start = data.len();
                    data.resize(stop, 0);
                    for key in group.chunks_exact(width) {
                        let d = ((low(key) - low(first)) / step) as usize;
                        data[start + d / 8] |= 1 << (d % 8);
                    }
                }
                Kind::Progression(_) => {}
            }
            debug_assert_eq!(data.len(), stop);
        }
        Ok(Regions {
            entries,
            data,
            width,
            len,
        })
    }
}

pub(super) struct Regions {
    entries: Vec<Entry>,
    data: Vec<u8>,
    width: usize,
    len: usize,
}

struct Leaf<'a> {
    entry: Entry,
    first: &'a [u8],
    payload: &'a [u8],
    len: usize,
}

impl Regions {
    pub(super) fn retained_bytes(&self) -> usize {
        self.data.capacity() + self.entries.capacity() * size_of::<Entry>()
    }

    fn leaf(&self, i: usize) -> Leaf<'_> {
        let entry = self.entries[i];
        let next = self.entries.get(i + 1);
        let end = next.map_or(self.len, |e| e.rank);
        let stop = next.map_or(self.data.len(), |e| e.offset);
        let (first, payload) = self.data[entry.offset..stop].split_at(self.width);
        Leaf {
            entry,
            first,
            payload,
            len: end - entry.rank,
        }
    }

    // Rank and membership in one directory lookup. Gaps are charged to
    // the preceding leaf. Its local rank then saturates at its length.
    pub(super) fn rank(&self, key: &[u8]) -> usize {
        self.find::<true>(key).0
    }

    pub(super) fn contains(&self, key: &[u8]) -> bool {
        self.find::<false>(key).1
    }

    fn find<const RANK: bool>(&self, key: &[u8]) -> (usize, bool) {
        let after = self
            .entries
            .partition_point(|e| &self.data[e.offset..e.offset + self.width] <= key);
        if after == 0 {
            return (0, false);
        }
        let leaf = self.leaf(after - 1);
        let (rank, hit) = leaf.find::<RANK>(key);
        (leaf.entry.rank + rank, hit)
    }

    pub(super) fn iter(&self, range: Range<usize>) -> impl ExactSizeIterator<Item = Vec<u8>> + '_ {
        let mut i = self
            .entries
            .partition_point(|e| e.rank <= range.start)
            .saturating_sub(1);
        let mut bitmap = None;
        let mut expected = range.start;
        range.map(move |rank| {
            // Map::nth can skip calls to this closure, including whole leaves.
            if rank != expected {
                i = self.entries.partition_point(|e| e.rank <= rank) - 1;
                bitmap = None;
            } else if self.entries.get(i + 1).is_some_and(|e| e.rank == rank) {
                i += 1;
                bitmap = None;
            }
            expected = rank + 1;
            let leaf = self.leaf(i);
            let mut key = leaf.first.to_vec();
            leaf.write(rank - leaf.entry.rank, &mut key, &mut bitmap);
            key
        })
    }

    // The caller supplies storage for one key and calls once per rank.
    pub(super) fn reader(&self) -> impl FnMut(&mut [u8]) + '_ {
        let (mut i, mut j, mut bitmap) = (0, 0, None);
        move |key| {
            let leaf = self.leaf(i);
            key.copy_from_slice(leaf.first);
            leaf.write(j, key, &mut bitmap);
            j += 1;
            if j == leaf.len {
                i += 1;
                j = 0;
                bitmap = None;
            }
        }
    }

    pub(super) fn count(&self, mut accept: impl FnMut(&[u8]) -> bool) -> usize {
        let mut hits = 0;
        let mut buf = [0; 128];
        let key = &mut buf[..self.width];
        for i in 0..self.entries.len() {
            let leaf = self.leaf(i);
            let mut bitmap = None;
            key.copy_from_slice(leaf.first);
            for j in 0..leaf.len {
                leaf.write(j, key, &mut bitmap);
                hits += usize::from(accept(key));
            }
        }
        hits
    }

    // Count keys present in both sets, which must share one domain. Walk
    // the two directories in key order and pair only leaves whose key
    // intervals meet. No member list is allocated.
    pub(super) fn overlap(&self, other: &Self) -> usize {
        debug_assert_eq!(self.width, other.width);
        if std::ptr::eq(self, other) {
            return self.len;
        }
        let mut ends = [[0; 128]; 2];
        let (end, other_end) = ends.split_at_mut(1);
        let (end, other_end) = (&mut end[0][..self.width], &mut other_end[0][..self.width]);
        let (mut i, mut j, mut hits) = (0, 0, 0);
        while i < self.entries.len() && j < other.entries.len() {
            let (a, b) = (self.leaf(i), other.leaf(j));
            a.last(end);
            b.last(other_end);
            if &*end >= b.first && &*other_end >= a.first {
                hits += a.common(&b, end, other_end);
            }
            // Leaves of one set are ordered and disjoint, so the leaf
            // ending first cannot meet anything later in the other set.
            let order = (*end).cmp(other_end);
            i += usize::from(order.is_le());
            j += usize::from(order.is_ge());
        }
        hits
    }
}

mod overlap;
#[cfg(test)]
mod tests;

impl Leaf<'_> {
    fn find<const RANK: bool>(&self, key: &[u8]) -> (usize, bool) {
        let width = key.len();
        let tail = match self.entry.kind {
            Kind::Suffix(len) => len,
            _ => width.min(8),
        };
        if self.first[..width - tail] != key[..width - tail] {
            return (self.len, false);
        }
        if key == self.first {
            return (0, true);
        }
        match self.entry.kind {
            Kind::Suffix(_) => {
                let target = &key[width - tail..];
                let (mut lo, mut hi) = (0, self.len - 1);
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    if &self.payload[mid * tail..(mid + 1) * tail] < target {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                (
                    lo + 1,
                    lo < self.len - 1 && &self.payload[lo * tail..(lo + 1) * tail] == target,
                )
            }
            Kind::Progression(step) => {
                let d = low(key) - low(self.first);
                let rank = d.div_ceil(step).min(self.len as u64) as usize;
                (rank, rank < self.len && rank as u64 * step == d)
            }
            Kind::Bitmap(step) => {
                let offset = low(key) - low(self.first);
                // The next coordinate is the exclusive rank boundary
                // for a probe lying strictly between two multiples.
                let d = offset.div_ceil(step);
                if d >= (self.payload.len() * 8) as u64 {
                    return (self.len, false);
                }
                let byte = d as usize / 8;
                let mask = 1u8 << (d % 8);
                let hit = self.payload[byte] & mask != 0 && offset.is_multiple_of(step);
                if !RANK {
                    return (0, hit);
                }
                let rank = crate::prepared32::count_bytes_popcnt_portable(&self.payload[..byte])
                    + (self.payload[byte] & (mask - 1)).count_ones() as usize;
                (rank, hit)
            }
        }
    }

    // A cursor is always consumed in ascending rank order. Seek a bitmap
    // only on the first call and keep the next bit for successive keys.
    fn write(&self, index: usize, key: &mut [u8], next: &mut Option<usize>) {
        let delta = match self.entry.kind {
            Kind::Suffix(tail) => {
                if index != 0 {
                    let start = key.len() - tail;
                    key[start..].copy_from_slice(&self.payload[(index - 1) * tail..index * tail]);
                }
                return;
            }
            Kind::Progression(step) => index as u64 * step,
            Kind::Bitmap(step) => {
                let mut skip = if next.is_some() { 0 } else { index };
                let start = next.unwrap_or(0);
                let mut byte = start / 8;
                let mut bits = self.payload[byte] & (u8::MAX << (start % 8));
                while bits.count_ones() as usize <= skip {
                    skip -= bits.count_ones() as usize;
                    byte += 1;
                    bits = self.payload[byte];
                }
                for _ in 0..skip {
                    bits &= bits - 1;
                }
                let at = byte * 8 + bits.trailing_zeros() as usize;
                *next = Some(at + 1);
                at as u64 * step
            }
        };
        let n = key.len().min(8);
        let start = key.len() - n;
        key[start..].copy_from_slice(&(low(self.first) + delta).to_be_bytes()[8 - n..]);
    }
}
