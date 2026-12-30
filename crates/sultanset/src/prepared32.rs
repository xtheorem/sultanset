//! Read-only query index for the full u32 universe.
use crate::Error;
use std::cmp::Ordering;

mod array;
mod stride;

/// An immutable index for repeated intersections over the full 32-bit universe.
///
/// Constant gaps over at least three keys need no heap payload.
/// Otherwise this trades memory for query time. Sparse regions hold sorted
/// low halves. Within each 16-bit prefix a bitmap can start late, end early,
/// and cost up to 12 bytes per member. Each block gets a share of a
/// 64 KiB allowance, above which its payload must fit in four bytes per
/// member. Directory storage is additional. For a smaller
/// retained representation or a clipped domain see [`crate::AdaptiveSet`].
///
/// ```
/// use sultanset::{Error, Prepared32};
/// let stock = Prepared32::new(&[7, 1, 7, u32::MAX])?;
/// let sold = Prepared32::from_sorted(&[1, 7, 9])?;
/// assert_eq!(stock.intersection_count(&sold), 2);
/// assert!(stock.contains(u32::MAX));
/// # Ok::<(), Error>(())
/// ```
pub struct Prepared32 {
    len: usize,
    first: u32,
    last: u32,
    varying: u32,
    gap_gcd: u32,
    full_cube: bool,
    fingerprint: u64,
    data: Data,
}

#[derive(Debug)]
enum Data {
    Stride,
    Flat(Vec<u32>),
    Blocks(Vec<Block>),
}

#[derive(Debug)]
struct Block {
    high: u16,
    data: Lows,
}

#[derive(Debug)]
enum Lows {
    List(Vec<u16>),
    Bits { start: usize, words: Vec<u64> },
}

fn buffer<T>(n: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::Capacity)?;
    Ok(v)
}

fn high(x: u32) -> u16 {
    (x >> 16) as u16
}

impl std::fmt::Debug for Prepared32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prepared32")
            .field("len", &self.len)
            .field("retained_bytes", &self.retained_bytes())
            .finish_non_exhaustive()
    }
}

impl Prepared32 {
    /// Copy, sort and deduplicate the input. Already sorted unique input
    /// can skip the temporary copy via [`Self::from_sorted`].
    pub fn new(values: &[u32]) -> Result<Self, Error> {
        let mut keys = buffer(values.len())?;
        keys.extend_from_slice(values);
        keys.sort_unstable();
        keys.dedup();
        Self::from_sorted(&keys)
    }

    /// Build directly from strictly increasing keys. A duplicate or
    /// descending pair returns [`Error::UnsortedKeys`].
    pub fn from_sorted(values: &[u32]) -> Result<Self, Error> {
        let len = values.len();
        let first = values.first().copied().unwrap_or(0);
        let last = values.last().copied().unwrap_or(0);
        let mut groups = 1;
        let mut varying = 0;
        for pair in values.windows(2) {
            if pair[0] >= pair[1] {
                return Err(Error::UnsortedKeys);
            }
            groups += usize::from(high(pair[0]) != high(pair[1]));
            varying |= first ^ pair[1];
        }
        // Every key lies on this lattice. Equality with its capacity
        // certifies every slot is occupied. No endpoint rounding.
        let gap_gcd = stride::gap_gcd(values);
        let data = if len >= 3 && (last - first) / gap_gcd == (len - 1) as u32 {
            Data::Stride
        } else if len <= 32 || len < groups * 8 {
            // A directory entry per isolated value costs more than the whole key.
            let mut flat = buffer(len)?;
            flat.extend_from_slice(values);
            Data::Flat(flat)
        } else {
            let mut blocks = buffer(groups)?;
            for keys in values.chunk_by(|a, b| high(*a) == high(*b)) {
                blocks.push(Block {
                    high: high(keys[0]),
                    data: Lows::build(keys, 8192 / groups)?,
                });
            }
            Data::Blocks(blocks)
        };
        // An empty intersection of fingerprints proves disjointness. A
        // collision only costs the exact comparison we would do anyway.
        let fingerprint = if len <= 64 {
            values.iter().fold(0u64, |bits, &key| {
                bits | (1u64 << (key.wrapping_mul(0x9e37_79b9) >> 26))
            })
        } else {
            u64::MAX
        };
        Ok(Self {
            len,
            first,
            last,
            varying,
            gap_gcd,
            full_cube: len as u64 == 1u64 << varying.count_ones(),
            fingerprint,
            data,
        })
    }

    /// Number of distinct members.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the index contains no members.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Heap capacity in bytes, including the directory and all payloads.
    /// Excludes the index object, allocator overhead and build temporaries.
    pub fn retained_bytes(&self) -> usize {
        match &self.data {
            Data::Stride => 0,
            Data::Flat(v) => v.capacity() * size_of::<u32>(),
            Data::Blocks(blocks) => {
                blocks.capacity() * size_of::<Block>()
                    + blocks
                        .iter()
                        .map(|b| match &b.data {
                            Lows::List(v) => v.capacity() * size_of::<u16>(),
                            Lows::Bits { words, .. } => words.capacity() * size_of::<u64>(),
                        })
                        .sum::<usize>()
            }
        }
    }

    /// Test one key without expanding any block.
    #[inline]
    pub fn contains(&self, key: u32) -> bool {
        if key < self.first || key > self.last {
            return false;
        }
        match &self.data {
            Data::Stride => (key - self.first).is_multiple_of(self.gap_gcd),
            Data::Flat(v) => v.binary_search(&key).is_ok(),
            Data::Blocks(blocks) => block_contains(blocks, key),
        }
    }

    /// Count common keys without allocation. The result fits in the
    /// shorter input slice's length even on a 32-bit host.
    #[inline]
    pub fn intersection_count(&self, other: &Self) -> usize {
        if self.last < other.first
            || other.last < self.first
            || self.fingerprint & other.fingerprint == 0
            || (self.first ^ other.first) & !(self.varying | other.varying) != 0
        {
            return 0;
        }
        if self.len == 1 {
            return usize::from(other.contains(self.first));
        }
        if other.len == 1 {
            return usize::from(self.contains(other.first));
        }
        // Strict uniqueness certifies that a set with k varying bits and
        // 2^k members contains every completion of its fixed bits. After
        // the conflict check only bits varying on both sides are free.
        if self.full_cube && other.full_cube {
            return 1usize << (self.varying & other.varying).count_ones();
        }
        match (&self.data, &other.data) {
            (Data::Stride, _) => stride::count(self, other),
            (_, Data::Stride) => stride::count(other, self),
            (Data::Flat(a), Data::Flat(b)) => flat_count(a, b),
            (Data::Flat(keys), Data::Blocks(blocks)) | (Data::Blocks(blocks), Data::Flat(keys)) => {
                mixed_count(keys, blocks)
            }
            (Data::Blocks(a), Data::Blocks(b)) => block_count(a, b),
        }
    }
}

fn flat_count(a: &[u32], b: &[u32]) -> usize {
    let (small, mut large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if let (Some(&first), Some(&last)) = (small.first(), small.last())
        && (last - first) as usize == small.len() - 1
    {
        let i = large.partition_point(|&v| v < first);
        return large[i..].partition_point(|&v| v <= last);
    }
    if small.len() <= large.len() / 8 {
        return small
            .iter()
            .filter(|key| large.binary_search(key).is_ok())
            .count();
    }
    let mut count = 0;
    for &key in small {
        while let Some((&v, tail)) = large.split_first() {
            if v > key {
                break;
            }
            large = tail;
            if v == key {
                count += 1;
                break;
            }
        }
        if large.is_empty() {
            break;
        }
    }
    count
}

// Search the directory once per prefix. Use O(1) indexing when the block
// directory is contiguous, branch-free probes for full bitmaps, and the
// specialized u16 array kernel (via a stack buffer) for multi-key list groups.
fn mixed_count(keys: &[u32], mut blocks: &[Block]) -> usize {
    if blocks.is_empty() {
        return 0;
    }
    let first_high = blocks[0].high;
    let dense = usize::from(blocks[blocks.len() - 1].high - first_high) + 1 == blocks.len();
    let mut hits = 0;
    for group in keys.chunk_by(|x, y| high(*x) == high(*y)) {
        let prefix = high(group[0]);
        let block = if dense {
            let Some(offset) = prefix.checked_sub(first_high) else {
                continue;
            };
            let Some(block) = blocks.get(usize::from(offset)) else {
                break;
            };
            block
        } else {
            while blocks.first().is_some_and(|b| b.high < prefix) {
                blocks = skip(blocks, prefix);
            }
            let Some((block, tail)) = blocks.split_first() else {
                break;
            };
            if block.high != prefix {
                continue;
            }
            blocks = tail;
            block
        };
        match &block.data {
            Lows::Bits { start, words } => {
                if let Ok(full) = <&[u64; 1024]>::try_from(words.as_slice()) {
                    hits += group
                        .iter()
                        .map(|&k| {
                            let low = k as u16;
                            (full[low as usize / 64] >> (low % 64)) as usize & 1
                        })
                        .sum::<usize>();
                } else {
                    hits += group
                        .iter()
                        .filter(|&&k| bit(words, *start, k as u16))
                        .count();
                }
            }
            Lows::List(list) => {
                if group.len() == 1 {
                    hits += usize::from(list.binary_search(&(group[0] as u16)).is_ok());
                } else if group.len() <= 64 {
                    let mut buf = [0u16; 64];
                    for (dst, &k) in buf.iter_mut().zip(group) {
                        *dst = k as u16;
                    }
                    hits += array::count(&buf[..group.len()], list);
                } else {
                    let mut rest = list.as_slice();
                    for chunk in group.chunks(64) {
                        let mut buf = [0u16; 64];
                        for (dst, &k) in buf.iter_mut().zip(chunk) {
                            *dst = k as u16;
                        }
                        let lows = &buf[..chunk.len()];
                        if rest.is_empty() || lows[0] > rest[rest.len() - 1] {
                            break;
                        }
                        if lows[lows.len() - 1] < rest[0] {
                            continue;
                        }
                        let lo = rest.partition_point(|&v| v < lows[0]);
                        rest = &rest[lo..];
                        if rest.is_empty() {
                            break;
                        }
                        let hi = rest.partition_point(|&v| v <= lows[lows.len() - 1]);
                        hits += array::count(lows, &rest[..hi]);
                        rest = &rest[hi..];
                    }
                }
            }
        }
    }
    hits
}

#[inline]
fn block_contains(blocks: &[Block], key: u32) -> bool {
    let base = blocks[0].high;
    let offset = high(key).wrapping_sub(base) as usize;
    let block = if usize::from(blocks[blocks.len() - 1].high - base) + 1 == blocks.len() {
        // Every prefix in the span occurs. No directory search is needed.
        let Some(block) = blocks.get(offset) else {
            return false;
        };
        block
    } else {
        let Ok(i) = blocks.binary_search_by_key(&high(key), |b| b.high) else {
            return false;
        };
        &blocks[i]
    };
    let low = key as u16;
    match &block.data {
        Lows::List(v) => v.binary_search(&low).is_ok(),
        Lows::Bits { start, words } => bit(words, *start, low),
    }
}

fn block_count(mut a: &[Block], mut b: &[Block]) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    // If the larger directory is contiguous in high halves, index it in O(1)
    // directly from the shorter side.
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let base = long[0].high;
    if short.len() * 2 <= long.len()
        && usize::from(long[long.len() - 1].high - base) + 1 == long.len()
    {
        let mut hits = 0;
        for blk in short {
            let Some(offset) = blk.high.checked_sub(base) else {
                continue;
            };
            let Some(other) = long.get(usize::from(offset)) else {
                break;
            };
            hits += blk.data.count(&other.data);
        }
        return hits;
    }
    let mut hits = 0;
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        match x.high.cmp(&y.high) {
            Ordering::Less => a = skip(a, y.high),
            Ordering::Greater => b = skip(b, x.high),
            Ordering::Equal => {
                hits += x.data.count(&y.data);
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
    hits
}

fn skip(blocks: &[Block], key: u16) -> &[Block] {
    let tail = &blocks[1..];
    if tail.len() > 4 && tail[3].high < key {
        let mut lo = 3usize;
        let mut step = 4usize;
        let mut hi = lo + step;
        while hi < tail.len() && tail[hi].high < key {
            lo = hi;
            step <<= 1;
            hi = lo.saturating_add(step);
        }
        let end = hi.min(tail.len());
        let off = tail[lo..end].partition_point(|b| b.high < key);
        &tail[lo + off..]
    } else {
        tail
    }
}

#[inline]
fn bit(words: &[u64], start: usize, key: u16) -> bool {
    let i = (key as usize / 64).wrapping_sub(start);
    words
        .get(i)
        .is_some_and(|word| (word >> (key % 64)) & 1 != 0)
}

impl Lows {
    fn build(keys: &[u32], allowance: usize) -> Result<Self, Error> {
        let word = |key: u32| key as u16 as usize / 64;
        let start = word(keys[0]);
        let n = word(keys[keys.len() - 1]) - start + 1;
        // Bound bitmap space to 12 bytes per member. Tighter limits
        // forced costly list/list merges for moderately dense blocks.
        let limit = (3 * keys.len() / 2).min(allowance.max(keys.len() / 2));
        if n <= limit {
            let (start, n) = if n >= 896 && limit >= 1024 {
                (0, 1024)
            } else {
                (start, n)
            };
            let mut words = buffer(n)?;
            words.resize(n, 0);
            for &key in keys {
                words[word(key) - start] |= 1 << (key % 64);
            }
            Ok(Self::Bits { start, words })
        } else {
            let mut v = buffer(keys.len())?;
            v.extend(keys.iter().map(|&k| k as u16));
            Ok(Self::List(v))
        }
    }

    fn count(&self, other: &Self) -> usize {
        match (self, other) {
            (Self::List(a), Self::List(b)) => array::count(a, b),
            (Self::List(v), Self::Bits { start, words })
            | (Self::Bits { start, words }, Self::List(v)) => {
                // A full block admits a branch-free probe for every low half.
                if let Ok(full) = <&[u64; 1024]>::try_from(words.as_slice()) {
                    return v
                        .iter()
                        .map(|&k| (full[k as usize / 64] >> (k % 64)) as usize & 1)
                        .sum();
                }
                let lo = v.partition_point(|&k| k as usize / 64 < *start);
                let hi = v.partition_point(|&k| k as usize / 64 < *start + words.len());
                v[lo..hi]
                    .iter()
                    .map(|&k| (words[k as usize / 64 - start] >> (k % 64)) as usize & 1)
                    .sum()
            }
            (Self::Bits { start: x, words: a }, Self::Bits { start: y, words: b }) => {
                let lo = *x.max(y);
                let hi = (x + a.len()).min(y + b.len());
                if hi <= lo {
                    return 0;
                }
                let ax = &a[lo - x..hi - x];
                let by = &b[lo - y..hi - y];
                #[cfg(all(feature = "simd", target_arch = "x86_64"))]
                if ax.len() >= 8 {
                    return x86::count_large::<true, true>(ax, by);
                }
                count_words(ax, by)
            }
        }
    }
}

#[inline(always)]
fn count_words_direct(a: &[u64], b: &[u64]) -> usize {
    a.iter()
        .zip(b)
        .map(|(l, r)| (l & r).count_ones() as usize)
        .sum()
}

#[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
#[inline(always)]
fn csa2(a: [u64; 2], b: [u64; 2], c: [u64; 2]) -> ([u64; 2], [u64; 2]) {
    let u0 = a[0] ^ b[0];
    let h0 = (a[0] & b[0]) | (u0 & c[0]);
    let l0 = u0 ^ c[0];
    let u1 = a[1] ^ b[1];
    let h1 = (a[1] & b[1]) | (u1 & c[1]);
    let l1 = u1 ^ c[1];
    ([h0, h1], [l0, l1])
}

#[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
fn count_words_csa2(a: &[u64], b: &[u64]) -> usize {
    let n = a.len().min(b.len());
    let (a32, a_rem) = a[..n].as_chunks::<32>();
    let (b32, b_rem) = b[..n].as_chunks::<32>();
    let mut total = 0usize;
    let mut ones = [0u64; 2];
    let mut twos = [0u64; 2];
    let mut fours = [0u64; 2];
    let mut eights = [0u64; 2];
    for (x, y) in a32.iter().zip(b32) {
        let ld = |i: usize| [x[2 * i] & y[2 * i], x[2 * i + 1] & y[2 * i + 1]];
        let (t1, o) = csa2(ones, ld(0), ld(1));
        let (t2, o) = csa2(o, ld(2), ld(3));
        let (f1, t) = csa2(twos, t1, t2);
        let (t1, o) = csa2(o, ld(4), ld(5));
        let (t2, o) = csa2(o, ld(6), ld(7));
        let (f2, t) = csa2(t, t1, t2);
        let (e1, f) = csa2(fours, f1, f2);
        let (t1, o) = csa2(o, ld(8), ld(9));
        let (t2, o) = csa2(o, ld(10), ld(11));
        let (f1, t) = csa2(t, t1, t2);
        let (t1, o) = csa2(o, ld(12), ld(13));
        let (t2, o) = csa2(o, ld(14), ld(15));
        ones = o;
        let (f2, t) = csa2(t, t1, t2);
        twos = t;
        let (e2, f) = csa2(f, f1, f2);
        fours = f;
        let (sixteens, e) = csa2(eights, e1, e2);
        eights = e;
        total += ((sixteens[0].count_ones() + sixteens[1].count_ones()) as usize) * 16;
    }
    let fin = |v: [u64; 2]| (v[0].count_ones() + v[1].count_ones()) as usize;
    total += 8 * fin(eights) + 4 * fin(fours) + 2 * fin(twos) + fin(ones);
    total + count_words_direct(a_rem, b_rem)
}

#[inline]
fn count_words(a: &[u64], b: &[u64]) -> usize {
    #[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
    if a.len().min(b.len()) >= 64 {
        return count_words_csa2(a, b);
    }
    count_words_direct(a, b)
}

#[inline(always)]
fn count_bytes_and_direct(left: &[u8], right: &[u8]) -> usize {
    let n = left.len().min(right.len());
    let (a, left_tail) = left[..n].as_chunks::<8>();
    let (b, right_tail) = right[..n].as_chunks::<8>();
    let words: usize = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| (u64::from_ne_bytes(x) & u64::from_ne_bytes(y)).count_ones() as usize)
        .sum();
    let tail: usize = left_tail
        .iter()
        .zip(right_tail)
        .map(|(&x, &y)| (x & y).count_ones() as usize)
        .sum();
    words + tail
}

/// Portable byte-slice AND + popcount using 2-lane carry-save addition when
/// hardware popcount is not statically enabled.
#[inline]
pub(crate) fn count_bytes_and_portable(left: &[u8], right: &[u8]) -> usize {
    #[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
    {
        let n = left.len().min(right.len());
        if n >= 512 {
            let (a256, a_rem) = left[..n].as_chunks::<256>();
            let (b256, b_rem) = right[..n].as_chunks::<256>();
            let mut total = 0usize;
            let mut ones = [0u64; 2];
            let mut twos = [0u64; 2];
            let mut fours = [0u64; 2];
            let mut eights = [0u64; 2];
            for (x, y) in a256.iter().zip(b256) {
                let (xw, _) = x.as_chunks::<8>();
                let (yw, _) = y.as_chunks::<8>();
                let ld = |i: usize| {
                    [
                        u64::from_ne_bytes(xw[2 * i]) & u64::from_ne_bytes(yw[2 * i]),
                        u64::from_ne_bytes(xw[2 * i + 1]) & u64::from_ne_bytes(yw[2 * i + 1]),
                    ]
                };
                let (t1, o) = csa2(ones, ld(0), ld(1));
                let (t2, o) = csa2(o, ld(2), ld(3));
                let (f1, t) = csa2(twos, t1, t2);
                let (t1, o) = csa2(o, ld(4), ld(5));
                let (t2, o) = csa2(o, ld(6), ld(7));
                let (f2, t) = csa2(t, t1, t2);
                let (e1, f) = csa2(fours, f1, f2);
                let (t1, o) = csa2(o, ld(8), ld(9));
                let (t2, o) = csa2(o, ld(10), ld(11));
                let (f1, t) = csa2(t, t1, t2);
                let (t1, o) = csa2(o, ld(12), ld(13));
                let (t2, o) = csa2(o, ld(14), ld(15));
                ones = o;
                let (f2, t) = csa2(t, t1, t2);
                twos = t;
                let (e2, f) = csa2(f, f1, f2);
                fours = f;
                let (sixteens, e) = csa2(eights, e1, e2);
                eights = e;
                total += ((sixteens[0].count_ones() + sixteens[1].count_ones()) as usize) * 16;
            }
            let fin = |v: [u64; 2]| (v[0].count_ones() + v[1].count_ones()) as usize;
            total += 8 * fin(eights) + 4 * fin(fours) + 2 * fin(twos) + fin(ones);
            return total + count_bytes_and_direct(a_rem, b_rem);
        }
    }
    count_bytes_and_direct(left, right)
}

#[inline(always)]
fn count_bytes_popcnt_direct(bytes: &[u8]) -> usize {
    let (words, tail) = bytes.as_chunks::<8>();
    let w: usize = words
        .iter()
        .map(|&w| u64::from_ne_bytes(w).count_ones() as usize)
        .sum();
    let t: usize = tail.iter().map(|&b| b.count_ones() as usize).sum();
    w + t
}

/// Portable byte-slice popcount using 2-lane carry-save addition when hardware
/// popcount is not statically enabled.
#[inline]
pub(crate) fn count_bytes_popcnt_portable(bytes: &[u8]) -> usize {
    #[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
    if bytes.len() >= 512 {
        let (chunks, rem) = bytes.as_chunks::<256>();
        let mut total = 0usize;
        let mut ones = [0u64; 2];
        let mut twos = [0u64; 2];
        let mut fours = [0u64; 2];
        let mut eights = [0u64; 2];
        for chunk in chunks {
            let (w, _) = chunk.as_chunks::<8>();
            let ld = |i: usize| {
                [
                    u64::from_ne_bytes(w[2 * i]),
                    u64::from_ne_bytes(w[2 * i + 1]),
                ]
            };
            let (t1, o) = csa2(ones, ld(0), ld(1));
            let (t2, o) = csa2(o, ld(2), ld(3));
            let (f1, t) = csa2(twos, t1, t2);
            let (t1, o) = csa2(o, ld(4), ld(5));
            let (t2, o) = csa2(o, ld(6), ld(7));
            let (f2, t) = csa2(t, t1, t2);
            let (e1, f) = csa2(fours, f1, f2);
            let (t1, o) = csa2(o, ld(8), ld(9));
            let (t2, o) = csa2(o, ld(10), ld(11));
            let (f1, t) = csa2(t, t1, t2);
            let (t1, o) = csa2(o, ld(12), ld(13));
            let (t2, o) = csa2(o, ld(14), ld(15));
            ones = o;
            let (f2, t) = csa2(t, t1, t2);
            twos = t;
            let (e2, f) = csa2(f, f1, f2);
            fours = f;
            let (sixteens, e) = csa2(eights, e1, e2);
            eights = e;
            total += ((sixteens[0].count_ones() + sixteens[1].count_ones()) as usize) * 16;
        }
        let fin = |v: [u64; 2]| (v[0].count_ones() + v[1].count_ones()) as usize;
        total += 8 * fin(eights) + 4 * fin(fours) + 2 * fin(twos) + fin(ones);
        return total + count_bytes_popcnt_direct(rem);
    }
    count_bytes_popcnt_direct(bytes)
}

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
pub(crate) mod x86;

#[cfg(all(test, feature = "simd", target_arch = "x86_64"))]
#[test]
fn dispatched_bitmap_windows() {
    let a: Vec<u64> = (0..1032)
        .map(|i| 0xfdda_0001_7ace_215bu64.rotate_left(i))
        .collect();
    for i in 0..8 {
        for j in 0..8 {
            for n in [
                0, 1, 7, 8, 15, 16, 31, 32, 33, 63, 64, 65, 127, 128, 129, 1023, 1024,
            ] {
                let (x, y) = (&a[i..i + n], &a[j..j + n]);
                let expected = x
                    .iter()
                    .zip(y)
                    .map(|(a, b)| (0..64).filter(|bit| a & b & (1u64 << bit) != 0).count())
                    .sum::<usize>();
                assert_eq!(x86::count_large::<true, true>(x, y), expected);
                assert_eq!(x86::count_large::<true, false>(x, y), expected);
                assert_eq!(x86::count_large::<false, false>(x, y), expected);
            }
        }
    }
}

#[cfg(all(test, feature = "simd", target_arch = "x86_64"))]
#[test]
fn dispatched_byte_and_alternating_kernels() {
    let a: Vec<u8> = (0..2200)
        .map(|i| ((i * 73 + 17) ^ (i >> 2)) as u8)
        .collect();
    let b: Vec<u8> = (0..2200)
        .map(|i| ((i * 131 + 29) ^ (i >> 1)) as u8)
        .collect();
    for off_a in [0, 1, 3, 7, 15, 31] {
        for off_b in [0, 2, 5, 13, 29] {
            for len in [
                0, 1, 7, 8, 31, 63, 64, 65, 255, 256, 511, 512, 513, 1024, 1537,
            ] {
                let (x, y) = (&a[off_a..off_a + len], &b[off_b..off_b + len]);
                let exp_and: usize = x
                    .iter()
                    .zip(y)
                    .map(|(l, r)| (l & r).count_ones() as usize)
                    .sum();
                let exp_pop: usize = x.iter().map(|v| v.count_ones() as usize).sum();
                assert_eq!(x86::count_bytes_and::<true, true>(x, y), exp_and);
                assert_eq!(x86::count_bytes_and::<true, false>(x, y), exp_and);
                assert_eq!(x86::count_bytes_and::<false, false>(x, y), exp_and);
                assert_eq!(x86::count_bytes_popcnt::<true, true>(x), exp_pop);
                assert_eq!(x86::count_bytes_popcnt::<true, false>(x), exp_pop);
                assert_eq!(x86::count_bytes_popcnt::<false, false>(x), exp_pop);
            }
        }
    }
    for off_p in [0, 1, 3, 7, 15, 31] {
        for off_s in [0, 1, 5, 17, 31] {
            for plen in [0, 4, 8, 28, 32, 36, 64, 252, 256, 260, 512, 772] {
                let p = &a[off_p..off_p + plen];
                let s = &b[off_s..off_s + 2 * plen];
                for parity in [0u32, 1] {
                    let expected: usize = (0..plen * 8)
                        .filter(|&bit| {
                            let pb = (p[bit / 8] >> (bit % 8)) & 1;
                            let sb_idx = 2 * bit + parity as usize;
                            let sb = (s[sb_idx / 8] >> (sb_idx % 8)) & 1;
                            pb == 1 && sb == 1
                        })
                        .count();
                    assert_eq!(x86::count_alternating::<true, true>(p, s, parity), expected);
                    assert_eq!(
                        x86::count_alternating::<true, false>(p, s, parity),
                        expected
                    );
                    assert_eq!(
                        x86::count_alternating::<false, false>(p, s, parity),
                        expected
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod scalar_simd_coverage {
    use super::*;

    #[test]
    fn portable_vs_direct_scalar_and_isa_report() {
        let a64: Vec<u64> = (0..135)
            .map(|i| 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(i + 1))
            .collect();
        let b64: Vec<u64> = (0..135)
            .map(|i| 0xBF58_476D_1CE4_E5B9u64.wrapping_mul(i + 3))
            .collect();
        for n in [0usize, 1, 7, 31, 32, 33, 63, 64, 65, 96, 127, 128, 129, 135] {
            let direct = count_words_direct(&a64[..n], &b64[..n]);
            assert_eq!(count_words(&a64[..n], &b64[..n]), direct);
            #[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
            assert_eq!(count_words_csa2(&a64[..n], &b64[..n]), direct);
        }

        let a8: Vec<u8> = (0..1040)
            .map(|i| ((i * 73 + 17) ^ (i >> 2)) as u8)
            .collect();
        let b8: Vec<u8> = (0..1040)
            .map(|i| ((i * 131 + 29) ^ (i >> 1)) as u8)
            .collect();
        for off in [0usize, 1, 3, 7] {
            for n in [
                0usize, 1, 7, 8, 9, 31, 32, 64, 255, 256, 511, 512, 513, 520, 1024, 1031,
            ] {
                let (x, y) = (&a8[off..off + n], &b8[off..off + n]);
                assert_eq!(count_bytes_and_portable(x, y), count_bytes_and_direct(x, y));
                assert_eq!(count_bytes_popcnt_portable(x), count_bytes_popcnt_direct(x));
            }
        }

        let (arch, simd) = (std::env::consts::ARCH, cfg!(feature = "simd"));
        #[cfg(all(feature = "simd", target_arch = "x86_64"))]
        {
            let tag = |ok: bool| if ok { "AVAILABLE" } else { "SKIPPED(hardware)" };
            let (pop, sse, avx) = (
                is_x86_feature_detected!("popcnt"),
                is_x86_feature_detected!("sse4.2"),
                is_x86_feature_detected!("avx2"),
            );
            println!(
                "[simd-diff] runtime-isa: arch={arch} feature_simd={simd} popcnt={} sse4.2={} avx2={} avx2+popcnt={}",
                tag(pop),
                tag(sse),
                tag(avx),
                tag(avx && pop),
            );
        }
        #[cfg(not(all(feature = "simd", target_arch = "x86_64")))]
        {
            let why = if !simd {
                "feature \"simd\" disabled"
            } else {
                "non-x86_64 target"
            };
            println!(
                "[simd-diff] runtime-isa: arch={arch} feature_simd={simd} x86_simd=SKIPPED({why})"
            );
        }
    }
}
