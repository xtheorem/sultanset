//! Bulk decoding of 32-bit keys from stored coordinates.
//!
//! A core code determines its key through the mask and template, so sorted
//! codes and set bitmap positions become integers without building and
//! parsing a big-endian key for each member. Every function writes into a
//! slice that the caller has sized from the exact member count.
use super::masked::load_le_u64_partial;
use crate::packed::decode_u24;
use std::slice::ChunksExact;

/// Read whole big-endian keys.
pub(super) fn packed(keys: ChunksExact<'_, u8>, out: &mut [u32]) {
    debug_assert_eq!(keys.len(), out.len());
    for (out, key) in out.iter_mut().zip(keys) {
        *out = u32::from_be_bytes(key.try_into().expect("32-bit domain"));
    }
}

/// Map sorted `width`-byte codes (`0..=4`) to keys. A code of no bytes is
/// zero and can only stand for one member.
#[inline]
pub(super) fn list(codes: &[u8], width: usize, out: &mut [u32], key: impl Fn(u32) -> u32) {
    #[inline]
    fn fill<const W: usize>(codes: &[u8], out: &mut [u32], key: impl Fn([u8; W]) -> u32) {
        let codes = codes.as_chunks().0;
        debug_assert_eq!(codes.len(), out.len());
        for (out, &code) in out.iter_mut().zip(codes) {
            *out = key(code);
        }
    }
    match width {
        0 => out.fill(key(0)),
        1 => fill(codes, out, |[code]| key(code.into())),
        2 => fill(codes, out, |code| key(u16::from_be_bytes(code).into())),
        3 => fill(codes, out, |code| key(decode_u24(code))),
        4 => fill(codes, out, |code| key(u32::from_be_bytes(code))),
        _ => unreachable!("codes of a 32-bit key fit in four bytes"),
    }
}

/// Visit the set positions of a bitmap indexed by the bits of `mask`.
///
/// The low six varying bits select a position inside one bitmap word. The
/// others stay constant there, and count upward from word to word.
pub(super) fn bitmap(bits: &[u8], mask: u32, template: u32, out: &mut [u32]) {
    let high = (0..6).fold(mask, |rest, _| rest & rest.wrapping_sub(1));
    let low = mask & !high;
    // Without a varying bit the only position is zero, whatever the shift.
    let shift = low.trailing_zeros() % 32;
    if low >> shift & (low >> shift).wrapping_add(1) == 0 {
        return words(bits, high, template, out, |i| i << shift);
    }
    let mut table = [0; 64];
    let mut next = 0;
    for slot in &mut table {
        *slot = next;
        next = successor(next, low);
    }
    words(bits, high, template, out, |i| table[i as usize % 64]);
}

/// The next larger choice of bits inside `mask`, wrapping to zero.
#[inline]
fn successor(value: u32, mask: u32) -> u32 {
    value.wrapping_sub(mask) & mask
}

#[inline]
fn words(bits: &[u8], high: u32, template: u32, out: &mut [u32], low: impl Fn(u32) -> u32) {
    let (mut n, mut above) = (0, 0);
    let (whole, tail) = bits.as_chunks::<8>();
    let whole = whole.iter().map(|&word| u64::from_le_bytes(word));
    let tail = (!tail.is_empty()).then(|| load_le_u64_partial(tail));
    for mut word in whole.chain(tail) {
        let base = template | above;
        above = successor(above, high);
        if word == u64::MAX {
            for (i, out) in (0..).zip(&mut out[n..n + 64]) {
                *out = base | low(i);
            }
            n += 64;
            continue;
        }
        while word != 0 {
            out[n] = base | low(word.trailing_zeros());
            n += 1;
            word &= word - 1;
        }
    }
    debug_assert_eq!(n, out.len());
}

/// Merge sorted full keys into `out`, whose first keys are sorted and whose
/// last places are free, one per exception. No key is in both lists.
///
/// Work from the largest exception down. Every other key moves at most once.
pub(super) fn insert(exceptions: &[u8], out: &mut [u32]) {
    let exceptions = exceptions.as_chunks::<4>().0;
    let mut end = out.len() - exceptions.len();
    for (free, &key) in exceptions.iter().enumerate().rev() {
        let key = u32::from_be_bytes(key);
        // Bracket from the end, where the previous exception stopped.
        let (mut lo, mut hi, mut step) = (0, end, 1);
        while step <= end {
            if out[end - step] < key {
                lo = end - step + 1;
                break;
            }
            hi = end - step;
            step *= 2;
        }
        let at = lo + out[lo..hi].partition_point(|&other| other < key);
        // `free` exceptions remain below this one.
        out.copy_within(at..end, at + free + 1);
        out[at + free] = key;
        end = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent scatter, one bit at a time.
    fn deposit(code: u32, mask: u32) -> u32 {
        let places = (0..32).filter(|i| mask >> i & 1 == 1);
        places.enumerate().fold(0, |key, (j, i)| {
            key | (code.checked_shr(j as u32).unwrap_or(0) & 1) << i
        })
    }

    #[test]
    fn bitmaps_decode_every_position_under_varied_masks() {
        let masks: [u32; 15] = [
            0,
            1,
            1 << 31,
            0x8000_0001,
            0b111,
            0x3f << 26,
            0x7f << 25,
            0xff,
            0x0f0f,
            0x5555,
            0x8001_0041,
            0x8421_1248,
            0xff00_0000,
            0x0003_f03f,
            0xffff << 16,
        ];
        for mask in masks {
            let size = 1usize << mask.count_ones();
            for template in [0, !mask, 0x1234_5678 & !mask] {
                // Full, empty, sparse, dense and end-heavy selections.
                let rules: [fn(usize, usize) -> bool; 6] = [
                    |_, _| true,
                    |_, _| false,
                    |i, _| i % 97 == 5,
                    |i, _| i % 7 != 3,
                    |i, n| i == 0 || i + 1 == n,
                    |i, _| i / 64 % 2 == 1,
                ];
                for rule in rules {
                    let mut bits = vec![0u8; size.div_ceil(8)];
                    let mut expected = Vec::new();
                    for i in (0..size).filter(|&i| rule(i, size)) {
                        bits[i / 8] |= 1 << (i % 8);
                        expected.push(template | deposit(i as u32, mask));
                    }
                    let mut out = vec![0; expected.len()];
                    bitmap(&bits, mask, template, &mut out);
                    assert_eq!(out, expected, "mask {mask:#x}, template {template:#x}");
                }
            }
        }
    }

    #[test]
    fn exceptions_land_between_any_core_keys() {
        // Every split of ten consecutive values between the two lists.
        for choice in 0u32..1 << 10 {
            let (odd, core): (Vec<u32>, Vec<u32>) = (0..10).partition(|i| choice >> i & 1 == 1);
            let bytes: Vec<u8> = odd.iter().flat_map(|k| k.to_be_bytes()).collect();
            let mut out = core;
            out.resize(10, 0);
            insert(&bytes, &mut out);
            assert!(out.iter().copied().eq(0..10), "{choice:#b}");
        }
        // Long moves in both directions of skew, with both extreme values.
        for step in [2usize, 3, 65, 1000] {
            let all: Vec<u32> = (0..5000).chain([u32::MAX - 1, u32::MAX]).collect();
            for exceptions_common in [false, true] {
                let pick = |i: usize| i.is_multiple_of(step) != exceptions_common;
                let odd = (0..all.len()).filter(|&i| pick(i));
                let bytes: Vec<u8> = odd.flat_map(|i| all[i].to_be_bytes()).collect();
                let core = (0..all.len()).filter(|&i| !pick(i));
                let mut out: Vec<u32> = core.map(|i| all[i]).collect();
                out.resize(all.len(), 0);
                insert(&bytes, &mut out);
                assert_eq!(out, all);
            }
        }
    }
}
