//! Exactness tests for dense bitmap intersections and dense rank across
//! `Prepared32` and `AdaptiveSet` (full u32, clipped domains, even/odd
//! alternating masks, sub-blocks, exceptions, and wide 64/128/1024-bit domains).
use std::collections::BTreeSet;
use sultanset::adaptive::{Layout, Options};
use sultanset::{AdaptiveSet, Count, Domain, Prepared32};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
}

fn merge_count_u32(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut hits) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                hits += 1;
                i += 1;
                j += 1;
            }
        }
    }
    hits
}

fn to_be_u32(xs: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(xs.len() * 4);
    for &x in xs {
        out.extend_from_slice(&x.to_be_bytes());
    }
    out
}

#[test]
fn prepared32_dense_window_boundaries_and_multi_container() {
    let mut rng = Rng(0xDE5E_0032_1234_5678);
    // Test overlapping bitmap windows crossing 8, 16, 32, 64, 128, 256, 512, 1024 words.
    let lens = [
        1usize, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 511, 512,
        1023, 1024,
    ];
    for &overlap_words in &lens {
        let start_a = if overlap_words <= 900 { 17 } else { 0 };
        let start_b = if overlap_words <= 900 { 17 + 13 } else { 0 };
        let end_a = (start_b + overlap_words).min(1024);
        let end_b = (end_a + 19).min(1024);
        let mut a = Vec::new();
        let mut b = Vec::new();
        for w in start_a..end_a {
            let bits = rng.next() | 1 | (1u64 << 63);
            for bit in 0..64u32 {
                if (bits >> bit) & 1 != 0 {
                    a.push((w as u32) * 64 + bit);
                }
            }
        }
        for w in start_b..end_b {
            let bits = rng.next() | 1 | (1u64 << 63);
            for bit in 0..64u32 {
                if (bits >> bit) & 1 != 0 {
                    b.push((w as u32) * 64 + bit);
                }
            }
        }
        let expected = merge_count_u32(&a, &b);
        let pa = Prepared32::from_sorted(&a).unwrap();
        let pb = Prepared32::from_sorted(&b).unwrap();
        assert_eq!(
            pa.intersection_count(&pb),
            expected,
            "overlap={overlap_words}"
        );
        assert_eq!(
            pb.intersection_count(&pa),
            expected,
            "overlap={overlap_words} rev"
        );
    }

    // Multi-container full u32 dense bitmaps with non-contiguous prefixes.
    let mut a = Vec::new();
    let mut b = Vec::new();
    for h in [0u32, 1, 2, 17, 255, 256, 4096, 65535] {
        let base = h << 16;
        for w in 0..1024u32 {
            let wa = rng.next();
            let wb = rng.next();
            for bit in 0..64u32 {
                if (wa >> bit) & 1 != 0 {
                    a.push(base + w * 64 + bit);
                }
                if (wb >> bit) & 1 != 0 {
                    b.push(base + w * 64 + bit);
                }
            }
        }
    }
    let expected = merge_count_u32(&a, &b);
    let pa = Prepared32::from_sorted(&a).unwrap();
    let pb = Prepared32::from_sorted(&b).unwrap();
    assert_eq!(pa.intersection_count(&pb), expected);
    assert_eq!(pb.intersection_count(&pa), expected);
}

#[test]
fn adaptive_dense_clipped_even_odd_and_full_u32() {
    let mut rng = Rng(0xAD49_71FE_0000_0001);
    let opts_dense = Options {
        force: Some(Layout::Dense),
        max_bytes: usize::MAX,
        ..Options::default()
    };
    // Test across sizes crossing 32B, 64B, 256B, 512B, 4KiB, 16KiB, 64KiB bitmaps.
    for bits in [8u32, 9, 10, 11, 12, 13, 15, 16, 17] {
        let span = 1u32 << bits;
        let clipped = Domain::with_len(32, Count::from(u64::from(span) + 13)).unwrap();
        let full = Domain::new(32).unwrap();

        let mut general = Vec::new();
        let mut evens = Vec::new();
        let mut odds = Vec::new();
        let mut general2 = Vec::new();
        for x in 0..span {
            let r = rng.next();
            if r & 3 != 0 {
                general.push(x);
            }
            if (r >> 2) & 3 != 0 {
                general2.push(x);
            }
            if x % 2 == 0 && (r >> 4) & 3 != 0 {
                evens.push(x);
            }
            if x % 2 == 1 && (r >> 6) & 3 != 0 {
                odds.push(x);
            }
        }

        for domain in [clipped, full] {
            let ag =
                AdaptiveSet::from_sorted_bytes(domain, to_be_u32(&general), opts_dense).unwrap();
            let ag2 =
                AdaptiveSet::from_sorted_bytes(domain, to_be_u32(&general2), opts_dense).unwrap();
            let ae = AdaptiveSet::from_sorted_bytes(domain, to_be_u32(&evens), opts_dense).unwrap();
            let ao = AdaptiveSet::from_sorted_bytes(domain, to_be_u32(&odds), opts_dense).unwrap();

            for (name, lx, ly, sa, sb) in [
                ("same", &general, &general2, &ag, &ag2),
                ("even_gen", &evens, &general, &ae, &ag),
                ("odd_gen", &odds, &general, &ao, &ag),
                ("even_odd", &evens, &odds, &ae, &ao),
            ] {
                let exp = Count::from(merge_count_u32(lx, ly) as u64);
                assert_eq!(
                    sa.intersection_count(sb).unwrap(),
                    exp,
                    "{name} bits={bits}"
                );
                assert_eq!(
                    sb.intersection_count(sa).unwrap(),
                    exp,
                    "{name} bits={bits} rev"
                );
            }

            // Exercise dense rank across small, medium, and large byte prefixes/suffixes.
            for frac in [0u32, 1, 7, 15, 31, 63, 64, 65, 511, 512, 513] {
                let q = frac.min(span);
                let exp_rank = general.partition_point(|&v| v < q) as u64;
                assert_eq!(
                    ag.rank(u64::from(q)).unwrap(),
                    Count::from(exp_rank),
                    "rank bits={bits} q={q}"
                );
            }
        }
    }
}

#[test]
fn adaptive_dense_subblock_and_alternating_nonzero_offsets_and_wide() {
    let mut rng = Rng(0x71DE_B175_0000_0002);
    // Test nonzero offsets inside `core` for both aligned sub-blocks and alternating even/odd,
    // including odd byte offsets (e.g., offset 1, 3, 7 bytes) and wide 64/128/1024-bit domains.
    for stride in [4usize, 8, 16, 128] {
        let domain = Domain::new(stride * 8).unwrap();
        let make_key = |v: u64| {
            let mut key = vec![0x5au8; stride];
            if stride == 4 {
                key.copy_from_slice(&(v as u32).to_be_bytes());
            } else {
                key[stride - 8..].copy_from_slice(&v.to_be_bytes());
            }
            key
        };

        // `big` varies in low 15 bits (4096-byte bitmap).
        // `sub` fixes bits 12..15 = 5 (nonzero offset 5*512 = 2560 bytes in `big`).
        // `alt_even` fixes bit 0 = 0 and bit 14 = 1 (offset 1024B in `big`).
        // `alt_odd` fixes bit 0 = 1 and bit 13..15 = 3 (offset inside `big`).
        let mut big = BTreeSet::new();
        let mut sub = BTreeSet::new();
        let mut alt_even = BTreeSet::new();
        let mut alt_odd = BTreeSet::new();
        for x in 0u64..(1 << 15) {
            let r = rng.next();
            if r & 3 != 0 {
                big.insert(make_key(x));
            }
            if (x >> 12) == 5 && (r >> 2) & 3 != 0 {
                sub.insert(make_key(x));
            }
            if (x & 1) == 0 && (x >> 14) == 1 && (r >> 4) & 3 != 0 {
                alt_even.insert(make_key(x));
            }
            if (x & 1) == 1 && (x >> 13) == 3 && (r >> 6) & 3 != 0 {
                alt_odd.insert(make_key(x));
            }
        }
        // Add a shared outlier to verify DenseExceptions path alongside dense core.
        let outlier = make_key(1u64 << 20);
        big.insert(outlier.clone());
        alt_even.insert(outlier.clone());
        alt_odd.insert(outlier);

        let build = |s: &BTreeSet<Vec<u8>>| {
            let raw: Vec<u8> = s.iter().flatten().copied().collect();
            AdaptiveSet::from_sorted(domain, raw).unwrap()
        };
        let s_big = build(&big);
        let s_sub = build(&sub);
        let s_even = build(&alt_even);
        let s_odd = build(&alt_odd);

        for (label, a, b, sa, sb) in [
            ("sub", &big, &sub, &s_big, &s_sub),
            ("even", &big, &alt_even, &s_big, &s_even),
            ("odd", &big, &alt_odd, &s_big, &s_odd),
            ("even_odd", &alt_even, &alt_odd, &s_even, &s_odd),
        ] {
            let exp = Count::from(a.intersection(b).count() as u64);
            assert_eq!(
                sa.intersection_count(sb).unwrap(),
                exp,
                "stride={stride} {label}"
            );
            assert_eq!(
                sb.intersection_count(sa).unwrap(),
                exp,
                "stride={stride} {label} rev"
            );
        }
    }
}
