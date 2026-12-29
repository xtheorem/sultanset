//! How two layouts with different varying bits describe the same keys.
//!
//! A frame fixes some key bits at template values and numbers the rest in
//! significance order. That number is the code of a key. If two frames fix a
//! bit at different values, they share no key. Otherwise each side's private
//! bits are fixed by the other template, so a shared key is determined by the
//! bits that vary on both sides. Those bits have the same order in both codes,
//! but may sit at different places.
//!
//! This concerns only keys that follow each template. Callers count separately
//! stored exceptions themselves, even when the frames conflict.
use super::masked::{WORDS, load, slice_chunks, store};
use super::merge::merge_u64_codes;
use crate::{Packed, packed::search_bytes};
use std::{cmp::Ordering, ops::Range, slice::ChunksExact};

pub(super) trait Frame {
    /// Fixed bits at full key width. Varying bits must be zero.
    fn template(&self) -> &[u8];
    /// Varying bits of every key word, least significant word first.
    fn masks(&self) -> impl Iterator<Item = u64> + '_;
    /// Collect the varying bits of any key, ignoring the fixed ones. Only for
    /// frames whose codes occupy at most eight bytes.
    fn code(&self, key: &[u8]) -> u64;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Relation {
    /// Some bit is fixed at opposite values.
    Disjoint,
    /// Equal codes mean equal keys.
    Same,
    /// Compatible templates, different varying bits.
    Unequal,
}

pub(super) fn relate(a: &impl Frame, b: &impl Frame) -> Relation {
    let (left, right) = (a.template(), b.template());
    let mut relation = Relation::Same;
    for (i, (x, y)) in a.masks().zip(b.masks()).enumerate() {
        if (load(left, i) ^ load(right, i)) & !(x | y) != 0 {
            return Relation::Disjoint;
        }
        if x != y {
            relation = Relation::Unequal;
        }
    }
    relation
}

/// Translation between the codes of two compatible frames whose shared bits
/// have equal spacing in both codes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shared {
    /// Shared bits in a code of the first frame.
    mask: u64,
    /// Private bits of the first frame at the values the second one fixes.
    from: u64,
    /// The same for the second frame.
    to: u64,
    /// Moves shared bits from the first code to the second. The bits land
    /// inside a code, so rotating acts as a shift in either direction.
    rotation: u32,
}

impl Shared {
    /// The frames must not conflict and their codes must fit in eight bytes.
    /// `None` means that no single shift aligns the shared bits.
    pub fn new(a: &impl Frame, b: &impl Frame) -> Option<Self> {
        let mut buffer = [0; WORDS * 8];
        let both = &mut buffer[..a.template().len()];
        for (i, (x, y)) in a.masks().zip(b.masks()).enumerate() {
            store(both, i, x & y);
        }
        let (mask, target) = (a.code(both), b.code(both));
        Self::from_codes(mask, target, a.code(b.template()), b.code(a.template()))
    }

    /// Both masks are expressed in their own frame. Private bits in each
    /// code take the values fixed by the other frame's template.
    #[inline]
    pub fn from_codes(mask: u64, target: u64, from: u64, to: u64) -> Option<Self> {
        let rotation = mask.trailing_zeros().wrapping_sub(target.trailing_zeros()) % 64;
        (mask.rotate_right(rotation) == target).then_some(Self {
            mask,
            from,
            to,
            rotation,
        })
    }

    /// The second code of a key, or `None` if the second frame excludes it.
    #[inline]
    pub fn translate(self, code: u64) -> Option<u64> {
        (code & !self.mask == self.from)
            .then(|| self.to | (code & self.mask).rotate_right(self.rotation))
    }

    /// Drop sorted first codes that lie outside the range of shared ones.
    /// The remaining codes still need [`Self::translate`].
    pub fn clip(self, codes: &[u8], width: usize) -> &[u8] {
        // Translation still checks every private bit. For a tiny list,
        // skip both searches and let that check do all the filtering.
        if codes.len() <= 8 * width {
            return codes;
        }
        let search = |code: u64| search_bytes(codes, &code.to_be_bytes()[8 - width..]);
        let (Ok(lo) | Err(lo)) = search(self.from);
        let hi = match search(self.from | self.mask) {
            Ok(i) => i + 1,
            Err(i) => i,
        };
        &codes[lo * width..hi * width]
    }

    /// Byte ranges of the two bitmaps that hold all shared keys, bit for bit.
    ///
    /// This needs every shared bit below every private bit, in both codes.
    /// Then the shared keys form one run of codes on each side, aligned to
    /// its own length. Runs shorter than a byte are declined. A private bit
    /// between shared ones would split the run, down to one key per piece.
    pub fn block(self) -> Option<(Range<usize>, Range<usize>)> {
        let one_run = self.mask & self.mask.wrapping_add(1) == 0;
        if !one_run || self.rotation != 0 || self.mask < 7 {
            return None;
        }
        let len = (self.mask >> 3) as usize + 1;
        let range = |start: u64| {
            let start = (start >> 3) as usize;
            start..start + len
        };
        Some((range(self.from), range(self.to)))
    }

    /// One private bit below a shared run selects the even or odd half
    /// of each word. All other private bits must be above the run.
    pub fn alternating_count(self, left: &[u8], right: &[u8]) -> Option<usize> {
        let target = self.mask.rotate_right(self.rotation);
        let (mask, from, to, compact, spread) = if target == self.mask << 1 {
            (self.mask, self.from, self.to, left, right)
        } else if self.mask == target << 1 {
            (target, self.to, self.from, right, left)
        } else {
            return None;
        };
        // At least 32 contiguous codes starting at bit zero. The two
        // slices are aligned to their own lengths by the private bits.
        if mask < 31 || mask & mask.wrapping_add(1) != 0 {
            return None;
        }
        let len = (mask >> 3) as usize + 1;
        Some(super::alternating::count(
            &compact[(from >> 3) as usize..][..len],
            &spread[(to >> 3) as usize..][..2 * len],
            (to & 1) as u32,
        ))
    }
}

/// Sorted codes of one contiguous span, read as words of their full keys.
/// Compared as words, skewed lists need no fixed-bit test per probe.
#[derive(Clone, Copy)]
pub(super) struct Codes<'a> {
    bytes: &'a [u8],
    width: usize,
    /// Low template word, zero inside the span.
    word: u64,
    shift: usize,
    /// All ones in the span, right-aligned.
    max: u64,
}

impl<'a> Codes<'a> {
    /// Codes for key bits [low, low + bits), or `None` unless the last
    /// eight key bytes hold them all.
    pub fn new(bytes: &'a [u8], template: &[u8], low: usize, bits: usize) -> Option<Self> {
        (low + bits <= 64).then(|| Self {
            bytes,
            width: bits.div_ceil(8),
            word: load(template, 0),
            shift: low,
            max: u64::MAX >> (64 - bits),
        })
    }

    #[inline]
    fn at(&self, i: usize) -> u64 {
        // Reading into the preceding code is cheaper than an exact load.
        let code = load(&self.bytes[..(i + 1) * self.width], 0);
        self.word | ((code & self.max) << self.shift)
    }

    /// Count keys shared with a packed list in the same domain.
    pub fn overlap(&self, other: &Packed, template: &[u8]) -> usize {
        // Literal strides let the compiler drop the multiplications.
        match template.len() {
            4 => self.count(other.keys(4), |key| {
                u32::from_be_bytes(key.try_into().unwrap()).into()
            }),
            8 => self.count(other.keys(8), |key| {
                u64::from_be_bytes(key.try_into().unwrap())
            }),
            stride => {
                let mut keys = other.keys(stride);
                if stride > 8 {
                    keys = agreeing_prefix(keys, &template[..stride - 8]);
                }
                self.count(keys, |key| load(key, 0))
            }
        }
    }

    /// All keys must agree with the template above their low words.
    #[inline]
    fn count(&self, keys: ChunksExact<'_, u8>, read: impl Fn(&[u8]) -> u64) -> usize {
        let get = |keys: &ChunksExact<'_, u8>, i| read(keys.clone().nth(i).unwrap());
        let (n, m) = (self.bytes.len() / self.width, keys.len());
        if n == 0 || m == 0 {
            return 0;
        }
        let (low, high) = (self.at(0), self.at(n - 1));
        let (head, tail) = (get(&keys, 0), get(&keys, m - 1));
        if low > tail || head > high {
            return 0;
        }
        let start = if head < low {
            lower_bound(0, m, low, |i| get(&keys, i))
        } else {
            0
        };
        let end = if tail > high {
            let end = lower_bound(start, m, high, |i| get(&keys, i));
            end + usize::from(get(&keys, end) == high)
        } else {
            m
        };
        let keys = slice_chunks(keys, start, end);
        let m = keys.len();
        let code = |key: &[u8]| {
            // A fixed bit that differs rotates above the span.
            let code = (read(key) ^ self.word).rotate_right(self.shift as u32);
            (code <= self.max).then_some(code)
        };
        // The cutoffs affect speed only. Plain merging won paired trials
        // at ratios of 9 and 14.
        if m >= n.saturating_mul(16) {
            let short = (0..n).map(|i| self.at(i));
            return probe(short, m, m / n >= 256, |i| get(&keys, i));
        }
        if n >= m.saturating_mul(256) {
            let found = |code: &u64| {
                let code = &code.to_be_bytes()[8 - self.width..];
                search_bytes(self.bytes, code).is_ok()
            };
            return keys.filter_map(code).filter(found).count();
        }
        if n >= m.saturating_mul(16) {
            return probe(keys.map(read), n, false, |i| self.at(i));
        }
        merge_u64_codes(self.bytes, self.width, keys, false, code)
    }
}

/// The run of sorted keys that start with `prefix`.
fn agreeing_prefix<'a>(keys: ChunksExact<'a, u8>, prefix: &[u8]) -> ChunksExact<'a, u8> {
    // If both ends agree, so does everything between them.
    let agrees = |key: Option<&[u8]>| key.is_none_or(|key| key.starts_with(prefix));
    if agrees(keys.clone().next()) && agrees(keys.clone().next_back()) {
        return keys;
    }
    let bound = |past: Ordering| {
        let (mut lo, mut hi) = (0, keys.len());
        while lo < hi {
            let mid = lo.midpoint(hi);
            let order = keys.clone().nth(mid).unwrap()[..prefix.len()].cmp(prefix);
            if order < past {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    };
    let (start, end) = (bound(Ordering::Equal), bound(Ordering::Greater));
    slice_chunks(keys, start, end)
}

/// First index in [start, end) whose word is at least `target`, or `end`.
#[inline]
fn lower_bound(start: usize, end: usize, target: u64, get: impl Fn(usize) -> u64) -> usize {
    let (mut base, mut size) = (start, end - start);
    if size == 0 {
        return end;
    }
    while size > 1 {
        let half = size / 2;
        let mid = base + half;
        base = std::hint::select_unpredictable(get(mid) < target, mid, base);
        size -= half;
    }
    base + usize::from(get(base) < target)
}

/// Look up increasing words in a longer sorted list, moving forward only.
/// Search all that remains if matches are `far` apart, else bracket first.
#[inline]
fn probe(
    short: impl Iterator<Item = u64>,
    len: usize,
    far: bool,
    get: impl Fn(usize) -> u64,
) -> usize {
    let (mut next, mut hits) = (0, 0);
    for target in short {
        let mut end = len;
        if !far {
            let (start, mut step) = (next, 1);
            while step <= len - start {
                let probe = start + step - 1;
                if get(probe) >= target {
                    end = probe;
                    break;
                }
                next = probe + 1;
                step *= 2;
            }
        }
        next = lower_bound(next, end, target, &get);
        if next == len {
            break;
        }
        if get(next) == target {
            hits += 1;
            next += 1;
        }
    }
    hits
}
