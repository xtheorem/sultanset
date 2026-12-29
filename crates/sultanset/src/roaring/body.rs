//! Container bodies as stored, and counts for each pair of kinds.
use super::view::SKEW;
use super::{ends, runs};

/// A checked container body. Values are unaligned and little-endian.
#[derive(Clone, Copy)]
pub(super) enum Body<'a> {
    Array(&'a [[u8; 2]]),
    /// First value and length minus one, separated by gaps.
    Runs(&'a [[u8; 4]]),
    /// Exactly 8,192 bytes.
    Bitmap(&'a [u8]),
}
use Body::*;

impl Body<'_> {
    pub fn contains(&self, low: u16) -> bool {
        match self {
            Array(values) => values.binary_search_by_key(&low, value).is_ok(),
            Runs(list) => in_runs(list, low),
            Bitmap(bits) => bit(bits, low),
        }
    }

    pub fn overlap(&self, other: &Body<'_>) -> usize {
        match (self, other) {
            (Array(a), Array(b)) => arrays(a, b),
            (Array(a), Runs(b)) | (Runs(b), Array(a)) => array_runs(a, b),
            (Array(a), Bitmap(b)) | (Bitmap(b), Array(a)) => {
                a.iter().map(|v| usize::from(bit(b, value(v)))).sum()
            }
            (Runs(a), Runs(b)) => both_runs(a, b),
            (Runs(a), Bitmap(b)) | (Bitmap(b), Runs(a)) => runs(a.as_flattened())
                .map(|(first, last)| count_range(b, first as usize, last as usize))
                .sum(),
            (Bitmap(a), Bitmap(b)) => and_popcount(a, b),
        }
    }
}

fn value(v: &[u8; 2]) -> u16 {
    u16::from_le_bytes(*v)
}

fn bit(bits: &[u8], low: u16) -> bool {
    bits[usize::from(low / 8)] >> (low % 8) & 1 == 1
}

fn in_runs(list: &[[u8; 4]], low: u16) -> bool {
    let low = u32::from(low);
    let after = list.partition_point(|run| ends(run).0 <= low);
    after > 0 && ends(&list[after - 1]).1 >= low
}

fn arrays(a: &[[u8; 2]], b: &[[u8; 2]]) -> usize {
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut total = 0;
    if a.len() < b.len() / SKEW {
        let mut rest = b;
        for v in a {
            let v = value(v);
            rest = &rest[rest.partition_point(|w| value(w) < v)..];
            total += usize::from(rest.first().is_some_and(|w| value(w) == v));
        }
        return total;
    }
    // Compare whole blocks, then drop the one that ends first. A pair of equal
    // values meets once, because neither block can leave before the other
    // reaches it. Each lane counts at most the 4,096 values of an array.
    let (mut i, mut j) = (0, 0);
    let mut hits = [0u16; 8];
    while let (Some(x), Some(y)) = (block(a, i), block(b, j)) {
        for v in x {
            for (hit, w) in hits.iter_mut().zip(y) {
                *hit += u16::from(v == w);
            }
        }
        i += 8 * usize::from(x[7] <= y[7]);
        j += 8 * usize::from(y[7] <= x[7]);
    }
    total += hits.into_iter().map(usize::from).sum::<usize>();
    // Finish without a data-dependent branch.
    while i < a.len() && j < b.len() {
        let (v, w) = (value(&a[i]), value(&b[j]));
        total += usize::from(v == w);
        i += usize::from(v <= w);
        j += usize::from(w <= v);
    }
    total
}

#[inline(always)]
fn block(values: &[[u8; 2]], at: usize) -> Option<[u16; 8]> {
    let block: &[[u8; 2]; 8] = values.get(at..)?.first_chunk()?;
    Some(block.map(u16::from_le_bytes))
}

fn array_runs(values: &[[u8; 2]], list: &[[u8; 4]]) -> usize {
    if values.len() < list.len() / SKEW {
        return values.iter().filter(|v| in_runs(list, value(v))).count();
    }
    if list.len() < values.len() / SKEW {
        let mut rest = values;
        return runs(list.as_flattened())
            .map(|(first, last)| {
                rest = &rest[rest.partition_point(|v| u32::from(value(v)) < first)..];
                let inside = rest.partition_point(|v| u32::from(value(v)) <= last);
                rest = &rest[inside..];
                inside
            })
            .sum();
    }
    let (mut i, mut j, mut total) = (0, 0, 0);
    while i < values.len() && j < list.len() {
        let v = u32::from(value(&values[i]));
        let (first, last) = ends(&list[j]);
        let past = v > last;
        total += usize::from(v >= first && !past);
        i += usize::from(!past);
        j += usize::from(past);
    }
    total
}

fn both_runs(a: &[[u8; 4]], b: &[[u8; 4]]) -> usize {
    let (mut i, mut j, mut total) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (ends(&a[i]), ends(&b[j]));
        total += (x.1.min(y.1) + 1).saturating_sub(x.0.max(y.0)) as usize;
        i += usize::from(x.1 <= y.1);
        j += usize::from(y.1 <= x.1);
    }
    total
}

/// Set bits from `first` through `last`.
fn count_range(bits: &[u8], first: usize, last: usize) -> usize {
    let words = bits.as_chunks::<8>().0;
    let word = |i: usize| u64::from_le_bytes(words[i]);
    let (head, tail) = (!0 << (first % 64), !0 >> (63 - last % 64));
    let (i, j) = (first / 64, last / 64);
    if i == j {
        return (word(i) & head & tail).count_ones() as usize;
    }
    let edges = (word(i) & head).count_ones() + (word(j) & tail).count_ones();
    edges as usize + popcount(&bits[8 * (i + 1)..8 * j])
}

fn popcount(bits: &[u8]) -> usize {
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    if bits.len() >= 64 {
        return crate::prepared32::x86::count_bytes_popcnt::<true, true>(bits);
    }
    crate::prepared32::count_bytes_popcnt_portable(bits)
}

fn and_popcount(a: &[u8], b: &[u8]) -> usize {
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    return crate::prepared32::x86::count_bytes_and::<true, true>(a, b);
    #[cfg(not(all(feature = "simd", target_arch = "x86_64")))]
    crate::prepared32::count_bytes_and_portable(a, b)
}
