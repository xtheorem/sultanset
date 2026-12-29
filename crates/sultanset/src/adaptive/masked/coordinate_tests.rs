//! Counts between layouts with different varying bits. Expected answers come
//! from `u64` membership words over a six-bit universe, or from ordered sets
//! of whole keys. Path checks derive the expected route from bit positions,
//! without calling the coordinate helper.
use super::*;
use crate::{
    Domain,
    adaptive::{AdaptiveSet, Layout, Options, Repr, projection::Span},
};
use std::collections::BTreeSet;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let x = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
}

/// Six-bit keys, given by a membership word.
fn keys(members: u64) -> Vec<u8> {
    (0..64).filter(|key| members >> key & 1 == 1).collect()
}

fn chunks(bytes: &[u8], stride: usize) -> ChunksExact<'_, u8> {
    bytes.chunks_exact(stride)
}

/// All six-bit keys that match `fixed` outside `varying`.
fn cube(varying: u8, fixed: u8) -> u64 {
    (0..64u8)
        .filter(|key| key & !varying == fixed)
        .map(|key| 1u64 << key)
        .sum()
}

fn build(members: u64, varying: u8, fixed: u8, dense: bool) -> Masked {
    let words = |x: u8| {
        let mut out = [0; WORDS];
        out[0] = u64::from(x);
        out
    };
    let exceptions = (members & !cube(varying, fixed)).count_ones() as usize;
    let mask = Mask::forge(words(varying), words(fixed), exceptions);
    let raw = keys(members);
    Masked::new(mask, chunks(&raw, 1), 1, dense, usize::MAX).unwrap()
}

/// Every way to fix or vary each of six bits.
fn frames() -> impl Iterator<Item = (u8, u8)> {
    (0..64u8).flat_map(|varying| {
        (0..64u8)
            .filter(move |fixed| fixed & varying == 0)
            .map(move |fixed| (varying, fixed))
    })
}

fn projected(members: u64) -> Projection {
    let raw = keys(members);
    let span = Span::observe(chunks(&raw, 1));
    Projection::new(span, chunks(&raw, 1), 1, usize::MAX).unwrap()
}

/// Whether two unequal masks share at least three bits, all of them below
/// every private bit. Bits fixed on both sides take no place in a code.
fn one_block(a: u8, b: u8) -> bool {
    (a & b).count_ones() >= 3 && (a & b).ilog2() < (a ^ b).trailing_zeros()
}

/// Whether one private bit lies below at least five shared bits and all the
/// other private bits lie above them.
fn alternates(a: u8, b: u8) -> bool {
    let (shared, private) = (a & b, a ^ b);
    let rest = private & private.wrapping_sub(1);
    shared.count_ones() >= 5
        && private.trailing_zeros() < shared.trailing_zeros()
        && shared.ilog2() < rest.trailing_zeros()
}

#[test]
fn every_pair_of_six_bit_bitmaps() {
    let mut random = Random(1);
    // Full cores catch wrong offsets and lengths. Sparse ones catch wrong bits.
    let operands: Vec<_> = frames()
        .map(|(varying, fixed)| {
            let cube = cube(varying, fixed);
            let subset = cube & random.next();
            let outliers = !cube & random.next() & random.next() & random.next();
            [cube, subset, subset | outliers].map(|members| {
                (
                    members,
                    varying,
                    fixed,
                    build(members, varying, fixed, true),
                )
            })
        })
        .collect();
    assert_eq!(operands.len(), 729);
    let (mut same, mut disjoint, mut blocks, mut declined) = (0, 0, 0, 0);
    for left in &operands {
        for right in &operands {
            for (i, (x, a, t, left)) in left.iter().enumerate() {
                let (y, b, u, right) = &right[(i + usize::from(*a)) % 3];
                let expected = (x & y).count_ones() as usize;
                let got = left.shortcut(right);
                if let Some(got) = got {
                    assert_eq!(got, expected, "{a:06b}/{t:06b} {b:06b}/{u:06b}");
                }
                if (t ^ u) & !(a | b) != 0 {
                    disjoint += 1;
                    assert_eq!(got.is_some(), !left.exceptions_dominate(right));
                } else if a == b {
                    same += 1;
                    assert!(got.is_some());
                } else if left.members > 0 && right.members > 0 {
                    let cheap = !left.exceptions_dominate(right);
                    let aligned = one_block(*a, *b) || alternates(*a, *b);
                    assert_eq!(got.is_some(), aligned && cheap);
                    blocks += usize::from(got.is_some());
                    declined += usize::from(got.is_none());
                }
            }
        }
    }
    // The coordinate counts match an integer model of the same universe.
    assert_eq!((same, disjoint), (3 * 729, 3 * 413_792));
    assert!(blocks > 1000 && declined > 100_000, "{blocks} {declined}");
}

#[test]
fn projected_pairs_preserve_full_key_order_after_translation() {
    // Each side may vary any subset of six bits, with zero, one or
    // several matching shared coordinates after filtering.
    let mut rng = Random(4);
    let sets: Vec<_> = frames()
        .map(|(mask, fixed)| {
            let members = cube(mask, fixed) & rng.next();
            (members, projected(members))
        })
        .collect();
    for (x, left) in &sets {
        for (y, right) in &sets {
            assert_eq!(left.common(right), Some((x & y).count_ones() as usize));
        }
    }
}

#[test]
fn projected_lists_meet_every_six_bit_mask() {
    let mut random = Random(2);
    let mut lists = vec![projected(0), projected(1), projected(1 << 63)];
    let mut members = vec![0, 1, 1 << 63];
    for low in 0..6 {
        for width in 1..=6 - low {
            let varying = ((1u8 << width) - 1) << low;
            for fixed in (0..64u8).filter(|fixed| fixed & varying == 0) {
                for keep in [u64::MAX, random.next()] {
                    let set = cube(varying, fixed) & keep;
                    members.push(set);
                    lists.push(projected(set));
                }
            }
        }
    }
    let (mut bitmap, mut list) = (0, 0);
    for (varying, fixed) in frames() {
        let cube = cube(varying, fixed);
        let outliers = !cube & random.next() & random.next();
        for set in [0, cube, cube & random.next(), cube | outliers, outliers] {
            let dense = build(set, varying, fixed, true);
            let sorted = build(set, varying, fixed, false);
            for (other, p) in members.iter().zip(&lists) {
                let expected = Some((set & other).count_ones() as usize);
                if let got @ Some(_) = dense.overlap_projected(p) {
                    assert_eq!(got, expected);
                    bitmap += 1;
                }
                if let got @ Some(_) = sorted.overlap_projected(p) {
                    assert_eq!(got, expected);
                    list += 1;
                }
            }
        }
    }
    assert!(bitmap > 100_000 && list > 100_000, "{bitmap} {list}");
}

/// A key of `stride` bytes with `value` starting at bit `low`, over a fill.
fn wide(stride: usize, low: usize, width: usize, value: u64, fill: u8) -> Vec<u8> {
    let mut key = vec![fill; stride];
    for i in 0..width {
        let (byte, bit) = (stride - 1 - (low + i) / 8, 1 << ((low + i) % 8));
        key[byte] &= !bit;
        if value >> i & 1 == 1 {
            key[byte] |= bit;
        }
    }
    key
}

fn import(domain: Domain, set: &BTreeSet<Vec<u8>>, force: Layout) -> AdaptiveSet {
    let raw: Vec<u8> = set.iter().flatten().copied().collect();
    let options = Options {
        force: Some(force),
        max_bytes: raw.len() + (1 << 22),
        ..Options::default()
    };
    AdaptiveSet::from_sorted_bytes(domain, raw, options).unwrap()
}

/// Compare both operand orders and packed controls with an ordered set.
/// Return whether each order had a direct path.
fn compare(a: &AdaptiveSet, b: &AdaptiveSet, expected: usize) -> bool {
    let limit = 1 << 20;
    let [x, y] = [a, b].map(|set| set.to_packed(limit).unwrap());
    let expected = crate::Count::from(expected as u64);
    assert_eq!(a.overlap(b).unwrap(), expected);
    assert_eq!(b.overlap(a).unwrap(), expected);
    assert_eq!(a.intersection_count(&y).unwrap(), expected);
    assert_eq!(b.intersection_count(&x).unwrap(), expected);
    let direct = |a: &AdaptiveSet, b: &AdaptiveSet| match (&*a.repr, &*b.repr) {
        (Repr::Projected(a), Repr::Projected(b)) => a.common(b),
        (Repr::Masked { data: a, .. }, Repr::Masked { data: b, .. }) => a.shortcut(b),
        (Repr::Masked { data, .. }, Repr::Projected(p))
        | (Repr::Projected(p), Repr::Masked { data, .. }) => data.overlap_projected(p),
        _ => None,
    };
    let paths = [direct(a, b).is_some(), direct(b, a).is_some()];
    assert_eq!(paths[0], paths[1]);
    paths[0]
}

#[test]
fn shifted_coordinates_through_1024_bits() {
    let mut random = Random(3);
    for stride in [2, 4, 5, 8, 9, 16, 128] {
        let domain = Domain::new(8 * stride).unwrap();
        for low in [0, 3, 8, 60, 500, 8 * stride - 14] {
            if low + 14 > 8 * stride {
                continue;
            }
            let fill = random.next() as u8;
            // The left varies in bits 0..12 of the window, the right in 2..14
            // or 0..9, with values on the private bits that let them meet.
            let left: BTreeSet<_> = (0..4096)
                .filter(|_| !random.next().is_multiple_of(3))
                .map(|i| wide(stride, low, 14, i | 1 << 12, fill))
                .collect();
            let shifted = (0..4096u64).map(|i| i << 2 | 1);
            let inside = (0..512u64).map(|i| i | 5 << 9 | 1 << 12);
            let across: BTreeSet<_> = shifted
                .filter(|_| random.next().is_multiple_of(4))
                .map(|i| wide(stride, low, 14, i, fill))
                .collect();
            let nested: BTreeSet<_> = inside
                .filter(|_| random.next().is_multiple_of(2))
                .map(|i| wide(stride, low, 14, i, fill))
                .collect();
            // A single private low bit, including at bit 60 where the
            // shared bits straddle a word boundary.
            let alternating: BTreeSet<_> = (0..2048)
                .map(|i| wide(stride, low, 14, (i << 1) | 1 | 1 << 12, fill))
                .collect();
            for right in [&across, &nested, &alternating] {
                let hits = left.intersection(right).count();
                assert!(hits > 100);
                let bitmap = import(domain, &left, Layout::Dense);
                let list = import(domain, right, Layout::Projected);
                assert!(compare(&bitmap, &list, hits), "{stride} {low}");
                let bitmap = import(domain, right, Layout::Dense);
                let left_list = import(domain, &left, Layout::Projected);
                assert!(compare(&bitmap, &left_list, hits), "{stride} {low}");
                assert!(compare(&left_list, &list, hits), "{stride} {low}");
                // Two private low bits split the first pair into single keys.
                let other = import(domain, &left, Layout::Dense);
                assert_eq!(compare(&other, &bitmap, hits), right != &across);
            }
        }
    }
}

#[test]
fn unequal_projected_spans_beyond_one_word_fall_back() {
    let domain = Domain::new(128).unwrap();
    let pair = |width: u32| {
        let keys = [0u128, 1, 1 << (width - 1)].map(|n| n.to_be_bytes().to_vec());
        import(domain, &keys.into(), Layout::Projected)
    };
    assert!(!compare(&pair(65), &pair(64), 2));
}

// The slow case from the 0.2.0 interface trial. A long common prefix, unequal
// masks and one shared outlier at the last address of a clipped domain.
#[test]
fn clipped_domain_with_a_shared_exception() {
    let last = (1u128 << 120) + 16;
    let domain = Domain::with_len(128, crate::Count((last + 1).into())).unwrap();
    let left = |i: u128| (1 << 112) + 2 * i + u128::from(i.is_multiple_of(3));
    let right = |i: u128| {
        if i.is_multiple_of(2) {
            left(i)
        } else {
            (1 << 112) + 150_000 + 2 * i
        }
    };
    let set = |f: &dyn Fn(u128) -> u128| -> BTreeSet<Vec<u8>> {
        let keys = (0..49_999).map(f).chain([last]);
        keys.map(|key| key.to_be_bytes().to_vec()).collect()
    };
    let (left, right) = (set(&left), set(&right));
    let hits = left.intersection(&right).count();
    assert_eq!(hits, 25_001);
    let [a, b] = [&left, &right].map(|set| import(domain, set, Layout::DenseExceptions));
    assert!(compare(&a, &b, hits));
    // Automatic import picks the same layouts for these keys.
    for set in [&left, &right] {
        let raw: Vec<u8> = set.iter().flatten().copied().collect();
        let auto = AdaptiveSet::from_sorted_bytes(domain, raw, Options::default()).unwrap();
        assert_eq!(auto.layout(), Layout::DenseExceptions);
    }
    let list = import(domain, &right, Layout::Projected);
    compare(&a, &list, hits);
}

// A shortcut must not visit far more keys than the caller's own probes would.
#[test]
fn skewed_operands_keep_the_probe() {
    let domain = Domain::new(32).unwrap();
    let key = |i: u32| i.to_be_bytes().to_vec();
    let few: BTreeSet<_> = [0, 77, 4095].map(key).into();
    let many: BTreeSet<_> = (0..200_000).map(|i| key(i / 3 * 4 + i % 3)).collect();
    let hits = few.intersection(&many).count();
    let list = import(domain, &many, Layout::Projected);
    let bitmap = import(domain, &few, Layout::Dense);
    // Clipping leaves 3,072 of the 200,000 codes, still too many for 3 members.
    assert!(!compare(&bitmap, &list, hits));

    // Two aligned bitmaps, one with more exceptions than the other has keys.
    let cube = u64::from(u8::MAX);
    let crowded = build(cube | 0xffff << 16, 7, 0, true);
    let small = build(cube & 0x11, 15, 0, true);
    assert_eq!(crowded.exceptions.len(), 16);
    assert!(crowded.exceptions_dominate(&small));
    assert_eq!(crowded.shortcut(&small), None);
    // Disjoint cores, yet key 16 belongs to both through an exception.
    let distant = build(1 << 16, 15, 16, true);
    assert!(crowded.contains(&[16]) && distant.contains(&[16]));
    assert_eq!(crowded.shortcut(&distant), None);
    assert_eq!(distant.shortcut(&crowded), None);
    let plain = build(cube, 7, 0, true);
    assert_eq!(plain.shortcut(&small), Some(2));
}

// Packed windows end at the last projected key, up to the largest address.
#[test]
fn projected_windows_reach_both_ends_of_the_domain() {
    for width in [8, 13, 64, 65, 1024] {
        let domain = Domain::new(width).unwrap();
        let stride = domain.byte_len();
        let top = 0xff >> (8 * stride - width);
        let ends = |value: u8, high: bool| {
            let mut key = vec![if high { 0xff } else { 0 }; stride];
            key[0] &= top;
            key[stride - 1] = if high { !value } else { value };
            key
        };
        let all: Vec<_> = (0..4)
            .map(|i| ends(i, false))
            .chain((0..4).rev().map(|i| ends(i, true)))
            .collect();
        for a in 0..1usize << 8 {
            let pick = |bits: usize| -> BTreeSet<_> {
                let kept = (0..8).filter(|i| bits >> i & 1 == 1);
                kept.map(|i| all[i].clone()).collect()
            };
            let list = import(domain, &pick(a), Layout::Projected);
            for b in [0, 1, 0x80, 0x81, 0x3c, 0xff, a ^ 0xff, a & 0x5a] {
                let raw: Vec<u8> = pick(b).into_iter().flatten().collect();
                let packed = crate::Set::from_sorted_bytes(domain, raw).unwrap();
                let expected = (a & b).count_ones();
                let count = list.intersection_count(&packed).unwrap();
                assert_eq!(count, u64::from(expected).into(), "{width} {a:x} {b:x}");
            }
        }
    }
}

// Every pair of a projected list and a packed list over eight keys that
// differ inside the span, in a fixed low bit, or in the prefix above it.
#[test]
fn word_codes_match_packed_subsets() {
    for (stride, low) in [(1, 1), (3, 5), (4, 0), (4, 9), (8, 1), (8, 57), (9, 1)] {
        let domain = Domain::new(8 * stride).unwrap();
        let mut universe: Vec<_> = [0u64, 1, 2, 5]
            .map(|value| wide(stride, low, 3, value, 0x55))
            .into();
        for bit in [0, 7, 8 * stride - 1, (low + 3).min(8 * stride - 1)] {
            let mut key = universe[1].clone();
            key[stride - 1 - bit / 8] ^= 1 << (bit % 8);
            universe.push(key);
        }
        universe.sort();
        universe.dedup();
        let sets: Vec<BTreeSet<_>> = (0..1usize << universe.len())
            .map(|bits| {
                let kept = (0..universe.len()).filter(|i| bits >> i & 1 == 1);
                kept.map(|i| universe[i].clone()).collect()
            })
            .collect();
        let lists: Vec<_> = sets
            .iter()
            .map(|set| {
                let raw = set.iter().flatten().copied().collect();
                crate::Set::from_sorted_bytes(domain, raw).unwrap()
            })
            .collect();
        for (i, set) in sets.iter().enumerate() {
            let list = import(domain, set, Layout::Projected);
            for (j, packed) in lists.iter().enumerate() {
                let count = list.intersection_count(packed).unwrap();
                let expected = u64::from((i & j).count_ones());
                assert_eq!(count, expected.into(), "{stride} {low} {i:x} {j:x}");
            }
        }
    }
}

// Size ratios on both sides of each cutoff between merging, bracketing and
// searching, for either operand, with code widths of one to eight bytes.
#[test]
fn word_codes_match_at_every_size_ratio() {
    let mut random = Random(5);
    for (stride, low, bits) in [
        (2, 3, 13),
        (4, 0, 32),
        (4, 7, 18),
        (8, 0, 64),
        (8, 11, 37),
        (8, 20, 44),
        (7, 1, 50),
        (16, 8, 56),
        (16, 9, 23),
        (128, 0, 17),
        (128, 40, 14),
    ] {
        let domain = Domain::new(8 * stride).unwrap();
        let mask = u64::MAX >> (64 - bits);
        let fill = random.next() as u8;
        // Both ends keep the span fixed while the density varies.
        let mut draw = |n: usize| -> BTreeSet<Vec<u8>> {
            let step = mask / 5000;
            let values = (0..n).map(|_| random.next() % 5000 * step);
            let ends = [0, mask].into_iter().chain(values);
            ends.map(|v| wide(stride, low, bits, v, fill)).collect()
        };
        let sizes = [1, 14, 220, 256, 3500].map(&mut draw);
        for left in &sizes {
            let list = import(domain, left, Layout::Projected);
            for right in &sizes {
                // Keys outside the span also have to be rejected.
                for noise in [0, 60] {
                    let mut right = right.clone();
                    let mut key = right.first().unwrap().clone();
                    for i in 0..noise {
                        let bit = i * 37 % (8 * stride);
                        key[bit / 8] ^= 1 << (bit % 8);
                        right.insert(key.clone());
                    }
                    let raw: Vec<u8> = right.iter().flatten().copied().collect();
                    let packed = crate::Set::from_sorted_bytes(domain, raw).unwrap();
                    let expected = left.intersection(&right).count() as u64;
                    let count = list.intersection_count(&packed).unwrap();
                    assert_eq!(count, expected.into(), "{stride} {low} {bits}");
                    let count = packed.complement().intersection_count(&list).unwrap();
                    assert_eq!(count, (left.len() as u64 - expected).into());
                }
            }
        }
    }
}
