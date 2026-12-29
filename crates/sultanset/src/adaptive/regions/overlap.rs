//! Intersection counts for one pair of leaves whose key intervals meet.
//!
//! Progressions and bitmaps are sets `base + step * i` in the low 64 bits.
//! Two of them meet in the residue class fixed by the Chinese remainder
//! theorem. Count that class directly, or test only its coordinates in a
//! bitmap. Every other pair walks a cursor over the fewer keys inside the
//! shared interval and probes the other leaf.
use super::{Kind, Leaf, low};
use std::ops::Range;

struct Run<'a> {
    base: u64,
    step: u64,
    // Greatest coordinate. `base + top * step` is the last key.
    top: u64,
    bits: Option<&'a [u8]>,
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

// Inverse of `a` modulo `m` for coprime inputs. Zero when `m` is one.
fn inverse(a: u64, m: u64) -> u128 {
    let (mut r, mut next) = (m as i128, (a % m) as i128);
    let (mut t, mut after) = (0i128, 1i128);
    while next != 0 {
        let q = r / next;
        (r, next) = (next, r - q * next);
        (t, after) = (after, t - q * after);
    }
    t.rem_euclid(m as i128) as u128
}

// Sixty-four bits starting at `at`, least significant first, zero-padded.
fn word(bits: &[u8], at: usize) -> u64 {
    let (byte, shift) = (at / 8, at % 8);
    let mut w = [0; 9];
    if byte < bits.len() {
        let end = bits.len().min(byte + 9);
        w[..end - byte].copy_from_slice(&bits[byte..end]);
    }
    let lo = u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
    (lo >> shift) | (u64::from(w[8]) << 1 << (63 - shift))
}

fn bit(bits: &[u8], at: usize) -> bool {
    bits[at / 8] & (1 << (at % 8)) != 0
}

impl Run<'_> {
    fn common(&self, other: &Self) -> usize {
        let (lead, lag) = if self.base <= other.base {
            (self, other)
        } else {
            (other, self)
        };
        let g = gcd(lead.step, lag.step);
        let apart = lag.base - lead.base;
        if !apart.is_multiple_of(g) {
            return 0;
        }
        // Least j with lag.base + j * lag.step in lead's residue class.
        // Starting from the later base keeps every candidate in both.
        let m = lead.step / g;
        let j = u128::from((m - apart / g % m) % m) * inverse(lag.step / g, m) % u128::from(m);
        let x = u128::from(lag.base) + j * u128::from(lag.step);
        let hi = (lead.base + lead.top * lead.step).min(lag.base + lag.top * lag.step);
        if x > u128::from(hi) {
            return 0;
        }
        let period = u128::from(m) * u128::from(lag.step);
        let n = ((u128::from(hi) - x) / period) as usize + 1;
        // Where the candidates start in a bitmap and how far apart they
        // lie. With one candidate the period may exceed the bitmap.
        let place = |r: &Self| {
            r.bits.map(|bits| {
                let at = ((x - u128::from(r.base)) / u128::from(r.step)) as usize;
                let stride = if n > 1 {
                    (period / u128::from(r.step)) as usize
                } else {
                    1
                };
                (bits, at, stride)
            })
        };
        let (a, b) = (place(self), place(other));
        if a.is_none() && b.is_none() {
            return n;
        }
        let mut hits = 0;
        if a.is_none_or(|p| p.2 == 1) && b.is_none_or(|p| p.2 == 1) {
            // Consecutive coordinates on every bitmap side: AND shifted
            // words, or count one range against a progression.
            for k in (0..n).step_by(64) {
                let mut w = u64::MAX;
                for (bits, at, _) in [a, b].into_iter().flatten() {
                    w &= word(bits, at + k);
                }
                if n - k < 64 {
                    w &= (1 << (n - k)) - 1;
                }
                hits += w.count_ones() as usize;
            }
            return hits;
        }
        for k in 0..n {
            let on = |p: Option<(&[u8], usize, usize)>| {
                p.is_none_or(|(bits, at, stride)| bit(bits, at + k * stride))
            };
            hits += usize::from(on(a) && on(b));
        }
        hits
    }
}

impl Leaf<'_> {
    // Greatest coordinate of a bitmap. Its final byte is never empty.
    fn top(&self) -> u64 {
        let byte = self.payload.len() - 1;
        (byte * 8 + 7 - self.payload[byte].leading_zeros() as usize) as u64
    }

    fn run(&self) -> Option<Run<'_>> {
        let (step, top, bits) = match self.entry.kind {
            Kind::Suffix(_) => return None,
            Kind::Progression(step) => (step, self.len as u64 - 1, None),
            Kind::Bitmap(step) => (step, self.top(), Some(self.payload)),
        };
        Some(Run {
            base: low(self.first),
            step,
            top,
            bits,
        })
    }

    pub(super) fn last(&self, key: &mut [u8]) {
        key.copy_from_slice(self.first);
        match self.run() {
            Some(run) => {
                let n = key.len().min(8);
                let start = key.len() - n;
                let end = run.base + run.top * run.step;
                key[start..].copy_from_slice(&end.to_be_bytes()[8 - n..]);
            }
            None => {
                if let (Kind::Suffix(tail), true) = (self.entry.kind, self.len > 1) {
                    let start = key.len() - tail;
                    key[start..].copy_from_slice(&self.payload[self.payload.len() - tail..]);
                }
            }
        }
    }

    // Local ranks of the members lying in the closed interval lo..=hi.
    fn window(&self, lo: &[u8], hi: &[u8]) -> Range<usize> {
        let start = if lo <= self.first {
            0
        } else {
            self.find::<true>(lo).0
        };
        let end = if hi < self.first {
            0
        } else {
            let (rank, hit) = self.find::<true>(hi);
            rank + usize::from(hit)
        };
        start..end.max(start)
    }

    fn tail(&self, index: usize, len: usize) -> &[u8] {
        if index == 0 {
            &self.first[self.first.len() - len..]
        } else {
            &self.payload[(index - 1) * len..index * len]
        }
    }

    // The caller has checked that the two key intervals meet. `end` and
    // `other_end` are the last keys of self and other.
    pub(super) fn common(&self, other: &Self, end: &[u8], other_end: &[u8]) -> usize {
        let width = self.first.len();
        if let (Some(a), Some(b)) = (self.run(), other.run()) {
            // Each side fixes the bytes above its low word.
            let head = width - width.min(8);
            if self.first[..head] != other.first[..head] {
                return 0;
            }
            return a.common(&b);
        }
        let mine = self.window(other.first, other_end);
        let theirs = other.window(self.first, end);
        let mut hits = 0;
        if let (Kind::Suffix(s), Kind::Suffix(t)) = (self.entry.kind, other.entry.kind)
            && s == t
            && self.first[..width - s] == other.first[..width - s]
            && mine.len().max(theirs.len()) / 16 <= mine.len().min(theirs.len())
        {
            // Equal prefixes and comparable sizes: merge the stored tails.
            let (mut i, mut j) = (mine.start, theirs.start);
            while i < mine.end && j < theirs.end {
                let order = self.tail(i, s).cmp(other.tail(j, s));
                hits += usize::from(order.is_eq());
                i += usize::from(order.is_le());
                j += usize::from(order.is_ge());
            }
            return hits;
        }
        let (small, range, large) = if mine.len() <= theirs.len() {
            (self, mine, other)
        } else {
            (other, theirs, self)
        };
        let mut buf = [0; 128];
        let key = &mut buf[..width];
        key.copy_from_slice(small.first);
        let mut cursor = None;
        for index in range {
            small.write(index, key, &mut cursor);
            // Every key in the window is at or above the other first key.
            hits += usize::from(large.find::<false>(key).1);
        }
        hits
    }
}
