//! Expected answers come from a sorted set of whole keys and from bits read
//! one at a time, without the word helpers.
use super::*;
use std::collections::BTreeSet;

type Set = BTreeSet<Vec<u8>>;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let x = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    fn key(&mut self, stride: usize) -> Vec<u8> {
        (0..stride).map(|_| self.next() as u8).collect()
    }
}

/// Bit i of a key, counting from the least significant.
fn bit(key: &[u8], i: usize) -> bool {
    key[key.len() - 1 - i / 8] >> (i % 8) & 1 == 1
}

fn flip(key: &[u8], i: usize) -> Vec<u8> {
    let mut key = key.to_vec();
    let end = key.len() - 1;
    key[end - i / 8] ^= 1 << (i % 8);
    key
}

fn to_words(key: &[u8]) -> bits::Words {
    let mut out = [0; WORDS];
    for i in (0..8 * key.len()).filter(|&i| bit(key, i)) {
        out[i / 64] |= 1 << (i % 64);
    }
    out
}

fn and(a: &[u8], b: &[u8]) -> Vec<u8> {
    a.iter().zip(b).map(|(a, b)| a & b).collect()
}

fn chunks(bytes: &[u8], stride: usize) -> ChunksExact<'_, u8> {
    bytes.chunks_exact(stride)
}

fn flat(set: &Set) -> Vec<u8> {
    set.iter().flatten().copied().collect()
}

/// Compare a layout with the model, at the exact budget and one byte below.
fn check(set: &Set, mask: Mask, stride: usize, dense: bool, probes: &[Vec<u8>]) {
    let bytes = flat(set);
    let keys = bytes.chunks_exact(stride);
    let cost = mask.bytes(set.len(), stride, dense).unwrap();
    let built = Masked::new(mask, keys.clone(), stride, dense, cost).unwrap();
    assert_eq!(built.retained_bytes(), cost);
    assert!(matches!(
        Masked::new(mask, keys, stride, dense, cost - 1),
        Err(Error::Capacity)
    ));
    let mut iter = built.iter();
    for (i, key) in set.iter().enumerate() {
        assert_eq!(iter.len(), set.len() - i);
        assert_eq!(iter.next().as_ref(), Some(key));
    }
    assert_eq!(iter.len(), 0);
    assert!(iter.next().is_none() && iter.next().is_none());
    let mut expected = set.iter();
    let hits = built.count(|key| {
        assert_eq!(Some(key), expected.next().map(Vec::as_slice));
        key[stride - 1] & 1 == 1
    });
    assert!(expected.next().is_none());
    assert_eq!(hits, set.iter().filter(|key| bit(key, 0)).count());
    for key in set.iter().chain(probes) {
        assert_eq!(built.contains(key), set.contains(key), "{key:x?}");
    }
}

fn observe(set: &Set, stride: usize) -> Mask {
    Mask::observe(flat(set).chunks_exact(stride), stride)
}

#[test]
fn alternating_dense_blocks_in_both_orders() {
    for parity in [0, 1] {
        // One side fixes bit zero, the other bit eight. Both have a
        // private high bit. Exercise nonzero offsets in both bitmaps.
        let keys = |fixed, value, divisor| -> Set {
            (0u16..1024)
                .filter(|&x| x & fixed == value && x % divisor != 0)
                .map(|x| x.to_be_bytes().to_vec())
                .collect()
        };
        let a = keys(513, 512 + parity, 5);
        let b = keys(256, 256, 3);
        let left = build_masked(&a, observe(&a, 2), 2, true);
        let right = build_masked(&b, observe(&b, 2), 2, true);
        let expected = Some(a.intersection(&b).count());
        assert_eq!(left.shortcut(&right), expected);
        assert_eq!(right.shortcut(&left), expected);
    }
}

fn robust(set: &Set, stride: usize) -> Option<Mask> {
    // Test the cheaper of the two offers. Both must count their exceptions.
    let proposal = Mask::robust(flat(set).chunks_exact(stride), stride)?;
    let [list, dense] = [false, true].map(|dense| *proposal.mask(dense));
    assert_eq!(list.exceptions(), uncovered(set, &list));
    assert_eq!(dense.exceptions(), uncovered(set, &dense));
    let price = |mask: &Mask, dense| mask.bytes(set.len(), stride, dense);
    assert!(price(&list, false) <= price(&dense, false));
    let prefer = price(&dense, true).is_some_and(|b| Some(b) < price(&list, false));
    Some(if prefer { dense } else { list })
}

fn uncovered(set: &Set, mask: &Mask) -> usize {
    set.iter().filter(|key| !mask.covers(key)).count()
}

#[test]
fn gather_and_scatter_move_single_bits() {
    let mut random = Random(1);
    for stride in [1, 2, 7, 8, 9, 15, 16, 17, 64, 127, 128] {
        for round in 0..60 {
            let key = random.key(stride);
            let mut mask = random.key(stride);
            match round {
                0 => mask.fill(0),
                1 => mask.fill(0xff),
                2 => mask.fill(0x55),
                3 => mask.fill(0xaa),
                4..20 => mask = and(&mask, &random.key(stride)),
                20..30 => mask = and(&and(&mask, &random.key(stride)), &random.key(stride)),
                _ => {}
            }
            let steps: Vec<_> = plan(&to_words(&mask)).collect();
            let mut expected = [0u64; WORDS];
            let positions = (0..8 * stride).filter(|&i| bit(&mask, i));
            for (to, from) in positions.enumerate() {
                expected[to / 64] |= u64::from(bit(&key, from)) << (to % 64);
            }
            let gathered = gather(&steps, &key);
            assert_eq!(gathered, expected);
            let inside = and(&key, &mask);
            let template: Vec<_> = key.iter().zip(&inside).map(|(a, b)| a ^ b).collect();
            let mut out = template.clone();
            scatter(&steps, &gathered, &template, &mut out);
            assert_eq!(out, key);
        }
    }
}

/// One-byte keys below 2^bits, chosen by a bitmap.
fn subset(members: u32, bits: u32) -> Set {
    let keys = (0..1u8 << bits).filter(|key| members >> key & 1 == 1);
    keys.map(|key| vec![key]).collect()
}

#[test]
fn three_bit_subsets_match_under_every_mask() {
    let probes: Vec<_> = (0..8).map(|key| vec![key]).collect();
    for members in 0..1 << 8 {
        let set = subset(members, 3);
        for varying in 0..8u8 {
            for fixed in (0..8).filter(|fixed| fixed & varying == 0) {
                let words = |x: u8| to_words(&[x]);
                let mask = Mask::forge(words(varying), words(fixed), 0);
                let mask = Mask::forge(words(varying), words(fixed), uncovered(&set, &mask));
                for dense in [false, true] {
                    check(&set, mask, 1, dense, &probes);
                }
            }
        }
    }
}

// Every subset under the masks that import would propose. The four parts
// differ in membership of keys 0 and 1 and run in parallel.
fn four_bit_subsets(part: u32) {
    let probes: Vec<_> = (0..16).map(|key| vec![key]).collect();
    for members in (part..1 << 16).step_by(4) {
        let set = subset(members, 4);
        let mask = observe(&set, 1);
        assert_eq!((mask.exceptions(), uncovered(&set, &mask)), (0, 0));
        for dense in [false, true] {
            check(&set, mask, 1, dense, &probes);
        }
        if let Some(mask) = robust(&set, 1) {
            assert_eq!(mask.exceptions(), uncovered(&set, &mask));
            check(&set, mask, 1, false, &probes);
        }
    }
}

#[test]
fn four_bit_subsets_match_0() {
    four_bit_subsets(0);
}

#[test]
fn four_bit_subsets_match_1() {
    four_bit_subsets(1);
}

#[test]
fn four_bit_subsets_match_2() {
    four_bit_subsets(2);
}

#[test]
fn four_bit_subsets_match_3() {
    four_bit_subsets(3);
}

/// Keys with a random template and random values in the given bit positions.
fn pattern(random: &mut Random, stride: usize, positions: &[usize], n: usize) -> Set {
    let base = random.key(stride);
    let mut set = Set::new();
    for _ in 0..n {
        let noise = random.key(stride);
        let mut key = base.clone();
        for &i in positions.iter().filter(|&&i| bit(&noise, i)) {
            key = flip(&key, i);
        }
        set.insert(key);
    }
    set
}

#[test]
fn scattered_masks_and_outliers_match() {
    let mut random = Random(2);
    for stride in [1, 2, 3, 8, 9, 16, 31, 128] {
        for variables in [1, 5, 8, 9, 13, 64, 65, 300, 1024] {
            let mut positions: Vec<_> = (0..8 * stride).collect();
            for i in (1..positions.len()).rev() {
                positions.swap(i, random.next() as usize % (i + 1));
            }
            positions.truncate(variables);
            let mut set = pattern(&mut random, stride, &positions, 300);
            let clean = observe(&set, stride);
            assert!(clean.variables() <= variables);
            for outliers in [0, 1, 5] {
                for _ in 0..outliers {
                    set.insert(random.key(stride));
                }
                let mut probes: Vec<_> = (0..20).map(|_| random.key(stride)).collect();
                for key in set.iter().step_by(37) {
                    probes.extend((0..8 * stride).map(|i| flip(key, i)));
                }
                // The clean mask leaves the outliers out. The observed one
                // absorbs them. The robust one chooses.
                let forged =
                    Mask::forge(*clean.varying(), *clean.template(), uncovered(&set, &clean));
                for mask in [
                    Some(forged),
                    Some(observe(&set, stride)),
                    robust(&set, stride),
                ] {
                    let Some(mask) = mask else { continue };
                    assert_eq!(mask.exceptions(), uncovered(&set, &mask));
                    check(&set, mask, stride, false, &probes);
                    if mask.variables() <= 16 {
                        check(&set, mask, stride, true, &probes);
                    }
                }
            }
        }
    }
}

// The early finish must not hide a bit that varies in a single late key.
#[test]
fn observe_reads_every_open_bit() {
    let mut random = Random(3);
    for stride in [1, 3, 8, 9, 128] {
        for n in [1, 2, 3, 15, 16, 17, 130, 1000] {
            for clip in [0, 3] {
                let mut set = Set::new();
                for _ in 0..n {
                    let mut key = random.key(stride);
                    // Unused high bits, then low bits shared by all but one.
                    key[0] &= 0xff >> clip;
                    key[stride - 1] &= 0xe0;
                    set.insert(key);
                }
                for late in [None, set.iter().nth(set.len() / 2).cloned()] {
                    if let Some(key) = late {
                        set.insert(flip(&key, 2));
                    }
                    let first = set.first().unwrap();
                    let mask = observe(&set, stride);
                    for i in 0..8 * stride {
                        let varies = set.iter().any(|key| bit(key, i) != bit(first, i));
                        let word = |words: &bits::Words| words[i / 64] >> (i % 64) & 1 == 1;
                        assert_eq!(word(mask.varying()), varies);
                        assert_eq!(word(mask.template()), !varies && bit(first, i));
                    }
                }
            }
        }
    }
}

#[test]
fn robust_isolates_rare_keys() {
    let mut random = Random(4);
    let stride = 128;
    // Twelve bits spread across the key, with exceptions of two frequencies.
    let positions: Vec<_> = (0..12).map(|i| i * 83 + 5).collect();
    let clean = pattern(&mut random, stride, &positions, 3000);
    assert!(robust(&clean, stride).is_none());
    let mut set = clean.clone();
    for _ in 0..40 {
        set.insert(random.key(stride));
    }
    let mask = robust(&set, stride).unwrap();
    assert_eq!((mask.variables(), mask.exceptions()), (12, 40));
    assert_eq!(mask.varying(), observe(&clean, stride).varying());
    let again = robust(&set, stride).unwrap();
    assert_eq!(format!("{mask:?}"), format!("{again:?}"));

    // A regular list must not alias with the sample.
    let counter: Set = (0..4096u32)
        .map(|i| (i * 16).to_be_bytes().to_vec())
        .collect();
    let mask = observe(&counter, 4);
    assert_eq!(mask.variables(), 12);
    assert!(robust(&counter, 4).is_none());

    // Every key breaks some rare bit here, so no core is worth keeping.
    let noisy = |random: &mut Random| {
        let [a, b, c] = [(); 3].map(|()| random.key(stride));
        and(&and(&a, &b), &c)
    };
    let noisy: Set = (0..2000).map(|_| noisy(&mut random)).collect();
    assert!(robust(&noisy, stride).is_none());

    // Uniform keys offer nothing to leave out.
    let uniform: Set = (0..2000).map(|_| random.key(stride)).collect();
    assert!(robust(&uniform, stride).is_none());
    assert_eq!(observe(&uniform, stride).variables(), 1024);
}

#[test]
fn robust_masks_are_cheaper_and_certified() {
    let mut random = Random(5);
    let mut proposed = 0;
    for round in 0..2000 {
        let stride = [1, 2, 3, 8, 12][round % 5];
        let n = random.next() as usize % 200;
        // Bits are set with probabilities between 1/2 and 1/128.
        let mut set = Set::new();
        for _ in 0..n {
            let mut key = vec![0; stride];
            for i in 0..8 * stride {
                if random.next().trailing_zeros() as usize > (i + round) % 7 {
                    key = flip(&key, i);
                }
            }
            set.insert(key);
        }
        let cost = |mask: &Mask| {
            let costs = [false, true].map(|dense| mask.bytes(set.len(), stride, dense));
            costs.into_iter().flatten().min().unwrap()
        };
        if let Some(mask) = robust(&set, stride) {
            proposed += 1;
            assert!((1..=set.len() / 2).contains(&mask.exceptions()));
            assert_eq!(mask.exceptions(), uncovered(&set, &mask));
            assert!(cost(&mask) < cost(&observe(&set, stride)));
            check(&set, mask, stride, false, &[]);
        }
    }
    assert!(proposed > 100, "{proposed}");
}

#[test]
fn degenerate_and_infeasible_masks() {
    let probes = [vec![0; 128], vec![7; 128], vec![0xff; 128]];
    for set in [Set::new(), Set::from([vec![7; 128]])] {
        let mask = observe(&set, 128);
        assert_eq!((mask.variables(), mask.exceptions()), (0, 0));
        assert_eq!(mask.bytes(set.len(), 128, false), Some(128));
        assert_eq!(mask.bytes(set.len(), 128, true), Some(129));
        for dense in [false, true] {
            check(&set, mask, 128, dense, &probes);
        }
        assert!(robust(&set, 128).is_none());
    }

    let all = Mask::forge([u64::MAX; WORDS], [0; WORDS], 0);
    assert_eq!(all.bytes(5, 128, true), None);
    assert_eq!(all.bytes(usize::MAX / 64, 128, false), None);
    let mut low = [0; WORDS];
    low[0] = u64::MAX;
    assert_eq!(Mask::forge(low, [0; WORDS], 0).bytes(1, 128, true), None);
    // Representable, but far beyond a one-megabyte budget.
    low[0] >>= 65 - usize::BITS;
    let huge = Mask::forge(low, [0; WORDS], 0);
    assert!(huge.bytes(1, 128, true).is_some());
    let key = [0; 128];
    let refused = Masked::new(huge, chunks(&key, 128), 128, true, 1 << 20);
    assert!(matches!(refused, Err(Error::Capacity)));
    let many = Mask::forge([0; WORDS], [0; WORDS], usize::MAX / 2);
    assert_eq!(many.bytes(usize::MAX, 128, false), None);
    assert_eq!(many.bytes(1, 128, false), None);

    // A wrong exception count is refused in both directions.
    let keys = [0, 1, 2, 7];
    let mut low = [0; WORDS];
    low[0] = 3;
    for exceptions in 0..=5 {
        let mask = Mask::forge(low, [0; WORDS], exceptions);
        for dense in [false, true] {
            let built = Masked::new(mask, chunks(&keys, 1), 1, dense, usize::MAX);
            assert_eq!(built.is_ok(), exceptions == 1);
        }
    }
}

fn build_masked(set: &Set, mask: Mask, stride: usize, dense: bool) -> Masked {
    let bytes = flat(set);
    let cost = mask.bytes(set.len(), stride, dense).unwrap();
    let built = Masked::new(mask, chunks(&bytes, stride), stride, dense, cost).unwrap();
    assert_eq!(built.retained_bytes(), cost);
    built
}

fn build_packed(set: &Set, stride: usize) -> Packed {
    let domain = crate::Domain::new(stride * 8).unwrap();
    Packed::checked_bytes(domain, flat(set)).unwrap()
}

fn oracle_overlap(a: &Set, b: &Set) -> usize {
    a.intersection(b).count()
}

#[test]
fn and_popcount_matches_bytewise_across_all_tails() {
    let mut random = Random(6);
    for len in 0..=40 {
        let left: Vec<u8> = (0..len).map(|_| random.next() as u8).collect();
        let right: Vec<u8> = (0..len).map(|_| random.next() as u8).collect();
        let expected: usize = left
            .iter()
            .zip(&right)
            .map(|(a, b)| (a & b).count_ones() as usize)
            .sum();
        assert_eq!(and_popcount(&left, &right), expected, "len={len}");
    }
    // Verify Dense vs Dense shortcut exercises every tail remainder 1..=7 bytes
    // (variables = 0..=7) as well as multi-word bitmaps (variables = 8..=10).
    for vars in 0..=10 {
        let stride = 4;
        let domain_size = 1usize << vars;
        let mut a = Set::new();
        let mut b = Set::new();
        for i in 0..domain_size {
            let key = (0x1234_0000u32 | (i as u32)).to_be_bytes().to_vec();
            let r = random.next();
            if r & 1 != 0 {
                a.insert(key.clone());
            }
            if r & 2 != 0 {
                b.insert(key);
            }
        }
        let mut varying = [0u64; WORDS];
        if vars > 0 {
            varying[0] = (1u64 << vars) - 1;
        }
        let mut tmpl = [0u64; WORDS];
        tmpl[0] = 0x1234_0000;
        let ma = Mask::forge(varying, tmpl, 0);
        let mb = Mask::forge(varying, tmpl, 0);
        let da = build_masked(&a, ma, stride, true);
        let db = build_masked(&b, mb, stride, true);
        let expected = oracle_overlap(&a, &b);
        if da.core.len() <= da.members.min(db.members).saturating_mul(64) {
            assert_eq!(da.shortcut(&db), Some(expected), "vars={vars}");
        }
    }
}

#[test]
fn fast_mask_shapes_and_boundary_widths() {
    let mut random = Random(7);

    // Empty mask (0 varying bits)
    let singleton = Set::from([vec![0xab; 16]]);
    let empty_mask = observe(&singleton, 16);
    let m = build_masked(&singleton, empty_mask, 16, false);
    assert!(matches!(m.fast, FastMask::Empty));
    assert_eq!(m.overlap_packed(&build_packed(&singleton, 16)), 1);

    // U32: shift=0, shift>0, and full v=32
    for (shift, vars) in [(0usize, 10usize), (7, 10), (22, 10), (0, 32)] {
        let positions: Vec<usize> = (shift..shift + vars).collect();
        let set = pattern(&mut random, 4, &positions, 200);
        let mut varying = [0u64; WORDS];
        varying[0] = (u64::from(u32::MAX >> (32 - vars))) << shift;
        let first = to_words(set.first().unwrap());
        let tmpl = [
            first[0] & !varying[0],
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        let mask = Mask::forge(varying, tmpl, 0);
        let built = build_masked(&set, mask, 4, false);
        assert!(
            matches!(built.fast, FastMask::U32 { .. }),
            "shift={shift} vars={vars}"
        );
        let mut probes: Vec<Vec<u8>> = (0..64).map(|_| random.key(4)).collect();
        for k in set.iter().step_by(23) {
            probes.extend((0..32).map(|b| flip(k, b)));
        }
        check(&set, mask, 4, false, &probes);
        if vars <= 12 {
            let dense = build_masked(&set, mask, 4, true);
            assert!(matches!(dense.fast, FastMask::U32 { .. }));
            check(&set, mask, 4, true, &probes);
        }
    }

    // U64: shift=0, shift>0, and full v=64
    for (shift, vars) in [(0usize, 12usize), (13, 12), (52, 12), (0, 64)] {
        let positions: Vec<usize> = (shift..shift + vars).collect();
        let set = pattern(&mut random, 8, &positions, 200);
        let mut varying = [0u64; WORDS];
        varying[0] = (u64::MAX >> (64 - vars)) << shift;
        let first = to_words(set.first().unwrap());
        let mut tmpl = [0u64; WORDS];
        tmpl[0] = first[0] & !varying[0];
        let mask = Mask::forge(varying, tmpl, 0);
        let built = build_masked(&set, mask, 8, false);
        assert!(
            matches!(built.fast, FastMask::U64 { .. }),
            "shift={shift} vars={vars}"
        );
        let probes: Vec<Vec<u8>> = (0..64).map(|_| random.key(8)).collect();
        check(&set, mask, 8, false, &probes);
        if vars <= 12 {
            check(&set, mask, 8, true, &probes);
        }
    }

    // Window: stride < 8, low bits of wide key, high bits (byte_end < 8),
    // middle window (byte_end >= 8), and cross-64-bit-word boundary (bits 60..72)!
    for (stride, low, vars) in [
        (3usize, 0usize, 10usize),
        (3, 5, 10),
        (5, 8, 12),
        (16, 0, 12),
        (16, 60, 12),  // straddles word 0 and word 1!
        (16, 100, 10), // byte_end = 4 < 8 inside 16-byte key!
        (32, 80, 24),  // byte_end = 22 >= 8, width = 3
        (128, 0, 10),  // 1024-bit key, bottom 10 bits
        (128, 500, 16),
    ] {
        let positions: Vec<usize> = (low..low + vars).collect();
        let set = pattern(&mut random, stride, &positions, 150);
        let mut varying = [0u64; WORDS];
        for &b in &positions {
            varying[b / 64] |= 1u64 << (b % 64);
        }
        let first = to_words(set.first().unwrap());
        let tmpl: bits::Words = std::array::from_fn(|i| first[i] & !varying[i]);
        let mask = Mask::forge(varying, tmpl, 0);
        let built = build_masked(&set, mask, stride, false);
        assert!(
            matches!(built.fast, FastMask::Window { .. }),
            "stride={stride} low={low} vars={vars}"
        );
        let mut probes: Vec<Vec<u8>> = (0..40).map(|_| random.key(stride)).collect();
        for k in set.iter().step_by(31) {
            probes.push(flip(k, low.saturating_sub(1)));
            if low + vars < 8 * stride {
                probes.push(flip(k, low + vars));
            }
        }
        check(&set, mask, stride, false, &probes);
        if vars <= 12 {
            check(&set, mask, stride, true, &probes);
        }
    }

    // SingleWord non-contiguous (stride <= 8)
    let positions = vec![1, 5, 11, 17, 23, 29];
    let set = pattern(&mut random, 4, &positions, 64);
    let mask = observe(&set, 4);
    let built = build_masked(&set, mask, 4, true);
    assert!(matches!(built.fast, FastMask::SingleWord { .. }));
    let probes: Vec<Vec<u8>> = (0..64).map(|_| random.key(4)).collect();
    check(&set, mask, 4, true, &probes);
    check(&set, mask, 4, false, &probes);
}

#[test]
fn overlap_packed_and_shortcut_across_shapes_widths_and_exceptions() {
    let mut random = Random(8);
    // Test every combination of stride, mask shape, dense/list, exceptions, and
    // skewed/equal/disjoint packed operands against BTreeSet oracle.
    let configs: Vec<(usize, Vec<usize>, bool)> = vec![
        (1, vec![0, 1, 2, 3], true),               // Window small, shift=0
        (3, vec![4, 5, 6, 7, 8, 9, 10, 11], true), // Window small, shift>0
        (4, (0..10).collect(), true),              // U32 shift=0
        (4, (5..15).collect(), true),              // U32 shift>0
        (4, vec![0, 3, 7, 12, 18, 25, 30], true),  // SingleWord stride=4
        (8, (0..10).collect(), true),              // U64 shift=0
        (8, (20..30).collect(), true),             // U64 shift>0
        (8, (20..44).collect(), false),            // U64 width=3 (24 bits)
        (8, (10..50).collect(), false),            // U64 width=5 (40 bits)
        (8, (4..52).collect(), false),             // U64 width=6 (48 bits)
        (8, (2..58).collect(), false),             // U64 width=7 (56 bits)
        (8, (0..64).collect(), false),             // U64 width=8 (64 bits)
        (8, vec![0, 7, 15, 29, 41, 55, 63], true), // SingleWord stride=8
        (16, (0..10).collect(), true),             // Window wide, low bits
        (16, (60..70).collect(), true),            // Window cross-word
        (16, (100..110).collect(), true),          // Window byte_end<8
        (16, (0..10).map(|i| i * 11 + 1).collect(), true), // General multi-word dense
        (32, (0..24).map(|i| i * 10 + 3).collect(), false), // General width=3 (scat256)
        (32, (0..72).map(|i| i * 3 + 1).collect(), false), // General width=9 (>64 bits)
        (128, (0..10).collect(), true),            // 1024-bit Window low bits
        (128, (0..130).map(|i| i * 7 + 2).collect(), false), // 1024-bit width=17
    ];

    for (stride, positions, allow_dense) in configs {
        let base_a = pattern(&mut random, stride, &positions, 120);
        let clean = observe(&base_a, stride);
        let a_clean = base_a.clone();
        let mut a_dirty = base_a.clone();
        for _ in 0..7 {
            a_dirty.insert(random.key(stride));
        }

        // Build several packed operands B:
        // 0: empty, 1: tiny (2 keys), 2: comparable mixed (half overlap + uncovered noise),
        // 3: much larger (triggers tiny-core probe path), 4: disjoint low/high
        let mut b_tiny = Set::new();
        if let Some(k) = a_dirty.iter().next() {
            b_tiny.insert(k.clone());
        }
        b_tiny.insert(random.key(stride));

        let mut b_mixed = Set::new();
        for (idx, k) in a_dirty.iter().enumerate() {
            if idx % 2 == 0 {
                b_mixed.insert(k.clone());
            }
        }
        b_mixed.extend(pattern(&mut random, stride, &positions, 80));
        for _ in 0..40 {
            b_mixed.insert(random.key(stride));
        }

        let mut b_large = b_mixed.clone();
        b_large.extend(pattern(&mut random, stride, &positions, 600));
        for _ in 0..200 {
            b_large.insert(random.key(stride));
        }

        let b_empty = Set::new();
        let b_low = Set::from([vec![0u8; stride]]);
        let b_high = Set::from([vec![0xffu8; stride]]);

        let bs = [b_empty, b_tiny, b_mixed, b_large, b_low, b_high];
        let packed_bs: Vec<Packed> = bs.iter().map(|b| build_packed(b, stride)).collect();

        let forged_dirty = Mask::forge(
            *clean.varying(),
            *clean.template(),
            uncovered(&a_dirty, &clean),
        );

        let mut masked_variants = Vec::new();
        for (set_ref, mask) in [(&a_clean, clean), (&a_dirty, forged_dirty)] {
            masked_variants.push((set_ref, build_masked(set_ref, mask, stride, false)));
            if allow_dense && mask.variables() <= 14 {
                masked_variants.push((set_ref, build_masked(set_ref, mask, stride, true)));
            }
        }
        for (set_a, ma) in &masked_variants {
            for (set_b, pb) in bs.iter().zip(&packed_bs) {
                let expected = oracle_overlap(set_a, set_b);
                assert_eq!(
                    ma.overlap_packed(pb),
                    expected,
                    "overlap_packed mismatch stride={stride} dense={} exc={}",
                    ma.dense,
                    !ma.exceptions.is_empty()
                );
            }
        }

        // Cross-check Masked::shortcut across all pairs of masked_variants
        // (covers Dense/Dense, Dense/MaskedList, MaskedList/Dense, MaskedList/MaskedList,
        // both with and without exceptions!).
        for (set_x, mx) in &masked_variants {
            for (set_y, my) in &masked_variants {
                if let Some(got) = mx.shortcut(my) {
                    assert_eq!(
                        got,
                        oracle_overlap(set_x, set_y),
                        "shortcut mismatch stride={stride} x_dense={} y_dense={}",
                        mx.dense,
                        my.dense
                    );
                }
            }
        }
    }
}

#[test]
fn adaptive_intersection_preserves_inversion_and_rules_on_all_masked_layouts() {
    use crate::{
        Domain, Rule, Set as FullSet,
        adaptive::{AdaptiveSet, Layout, Options},
    };
    let mut random = Random(9);
    for (width, stride) in [(17usize, 3usize), (32, 4), (64, 8), (128, 16), (256, 32)] {
        let domain = Domain::new(width).unwrap();
        let positions: Vec<usize> = if width <= 64 {
            (2..12).collect()
        } else {
            (0..10).map(|i| i * 9 + 1).collect()
        };
        let mut keys = pattern(&mut random, stride, &positions, 300);
        // Clear padding bits above `width`.
        let top_mask = 0xffu8 >> (stride * 8 - width);
        let normalize = |mut k: Vec<u8>| {
            k[0] &= top_mask;
            k
        };
        keys = keys.into_iter().map(normalize).collect();
        for _ in 0..6 {
            keys.insert(normalize(random.key(stride)));
        }
        let raw_a = flat(&keys);

        let mut keys_b: Set = keys.iter().step_by(2).cloned().collect();
        for _ in 0..100 {
            keys_b.insert(normalize(random.key(stride)));
        }
        let packed_b = FullSet::from_sorted_bytes(domain, flat(&keys_b)).unwrap();
        let inverted_b = packed_b.complement();
        let rule_b = FullSet::rule(domain, Rule::Bit(width - 1)).unwrap();

        let expected_plain = oracle_overlap(&keys, &keys_b) as u64;
        let expected_inv = keys.len() as u64 - expected_plain;
        let expected_rule = keys.iter().filter(|k| bit(k, 0)).count() as u64;

        for force in [
            Some(Layout::Dense),
            Some(Layout::MaskedList),
            Some(Layout::DenseExceptions),
            Some(Layout::MaskedExceptions),
        ] {
            let built = AdaptiveSet::from_sorted_bytes(
                domain,
                raw_a.clone(),
                Options {
                    force,
                    max_bytes: raw_a.len() * 4 + 65536,
                    ..Default::default()
                },
            );
            let Ok(set_a) = built else {
                continue;
            };
            assert_eq!(
                set_a.intersection_count(&packed_b).unwrap(),
                expected_plain.into()
            );
            assert_eq!(
                set_a.intersection_count(&inverted_b).unwrap(),
                expected_inv.into()
            );
            assert_eq!(
                set_a.intersection_count(&rule_b).unwrap(),
                expected_rule.into()
            );
        }
    }
}
