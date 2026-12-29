//! Borrowed `AdaptiveSet::rank_bytes` must agree with `rank`, `Set::rank_bytes`,
//! and an independent sorted model across every layout, width, clip, nonmember
//! position, and invalid key.

use std::collections::BTreeSet;
use sultanset::{
    AdaptiveSet, Count, Domain, Error, Set,
    adaptive::{Layout, Options},
};

const ALL_LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];

fn encode_u128(value: u128, d: Domain) -> Vec<u8> {
    let n = d.byte_len();
    let mut out = vec![0u8; n.max(16)];
    let start = out.len() - 16;
    out[start..].copy_from_slice(&value.to_be_bytes());
    out.split_off(out.len() - n)
}

fn force_all_feasible(d: Domain, sorted: &[u8]) -> Vec<AdaptiveSet> {
    ALL_LAYOUTS
        .iter()
        .filter_map(|&layout| {
            let options = Options::default().with_layout(layout);
            AdaptiveSet::from_sorted_bytes(d, sorted.to_vec(), options)
                .ok()
                .inspect(|set| assert_eq!(set.layout(), layout))
        })
        .collect()
}

fn assert_rank_agrees(d: Domain, members: &[Vec<u8>], sets: &[AdaptiveSet], probes: &[Vec<u8>]) {
    let plain = Set::from_sorted_bytes(d, members.concat()).unwrap();
    for probe in probes {
        let expected =
            Count::from(members.partition_point(|m| m.as_slice() < probe.as_slice()) as u64);
        let endpoint = Count::from_be_bytes(d, probe).unwrap();
        assert_eq!(plain.rank_bytes(probe).unwrap(), expected);
        for set in sets {
            let got_borrowed = set.rank_bytes(probe).unwrap();
            let got_count = set.rank(endpoint.clone()).unwrap();
            assert_eq!(
                got_borrowed,
                expected,
                "layout {:?} disagreed with model on probe {probe:02x?}",
                set.layout()
            );
            assert_eq!(
                got_borrowed,
                got_count,
                "layout {:?} rank_bytes disagreed with rank on probe {probe:02x?}",
                set.layout()
            );
        }
    }
}

fn sub_one(key: &[u8]) -> Option<Vec<u8>> {
    let mut out = key.to_vec();
    for b in out.iter_mut().rev() {
        if *b > 0 {
            *b -= 1;
            return Some(out);
        }
        *b = 0xff;
    }
    None
}

fn add_one(d: Domain, key: &[u8]) -> Option<Vec<u8>> {
    d.address(key).ok()?.successor_bytes().ok()
}

#[test]
fn all_six_layouts_agree_on_members_and_nonmembers() {
    // 64-bit domain with clustered core keys sharing fixed high & low bits,
    // plus low, interior, and high exceptions flipping only 3 extra fixed bits
    // so that all 6 layouts (including exact Dense) are feasible together.
    let d = Domain::new(64).unwrap();
    let base: u64 = 0x1234_5678_0000_0005;
    let low_exc = base ^ (1 << 35); // flips one high fixed bit (1 -> 0), below core
    let mid_exc = (base | (18 << 4)) ^ 1; // flips one low fixed suffix bit, inside core range
    let high_exc = base | (1 << 32); // flips one high fixed bit (0 -> 1), above core
    let mut model = BTreeSet::new();
    model.insert(low_exc);
    for i in 0u64..48 {
        // Vary bits 4..10 (6 bits, low=4) and leave bits 0..4 fixed to 0x5.
        if i % 5 != 0 {
            model.insert(base | (i << 4));
        }
    }
    model.insert(mid_exc);
    model.insert(high_exc);

    let members: Vec<Vec<u8>> = model.iter().map(|v| v.to_be_bytes().to_vec()).collect();
    let sorted = members.concat();
    let sets = force_all_feasible(d, &sorted);
    let layouts: Vec<Layout> = sets.iter().map(AdaptiveSet::layout).collect();
    assert_eq!(
        layouts, ALL_LAYOUTS,
        "expected all 6 layouts to be feasible"
    );

    // Probe every member, its neighbors, template boundaries, and off-template
    // nonmembers disagreeing in prefix, suffix, and interior fixed bits.
    let mut probes: BTreeSet<Vec<u8>> = BTreeSet::new();
    probes.insert(0u64.to_be_bytes().to_vec());
    probes.insert(u64::MAX.to_be_bytes().to_vec());
    for m in &members {
        probes.insert(m.clone());
        if let Some(prev) = sub_one(m) {
            probes.insert(prev);
        }
        if let Some(next) = add_one(d, m) {
            probes.insert(next);
        }
    }
    for extra in [
        base - 1,
        base,
        base + 1,
        base + 4,
        base + 5,
        base + 6,
        base | (5 << 4),     // skipped core slot (nonmember matching template)
        base | (5 << 4) | 2, // nonmember disagreeing in low fixed suffix
        base | (63 << 4),
        base | (64 << 4),
        base ^ (1 << 40), // disagreeing in high fixed prefix
        base ^ (1 << 63),
        low_exc - 1,
        low_exc + 1,
        mid_exc - 1,
        mid_exc + 1,
        high_exc - 1,
        high_exc + 1,
    ] {
        probes.insert(extra.to_be_bytes().to_vec());
    }

    let probe_list: Vec<Vec<u8>> = probes.into_iter().collect();
    assert_rank_agrees(d, &members, &sets, &probe_list);
}

#[test]
fn empty_and_singleton_sets_across_feasible_layouts() {
    for d in [
        Domain::new(1).unwrap(),
        Domain::with_len(4, 10u64).unwrap(),
        Domain::with_len(9, 300u64).unwrap(),
        Domain::new(64).unwrap(),
        Domain::with_len(128, Count::from_u128((1u128 << 120) + 17)).unwrap(),
        Domain::new(1024).unwrap(),
    ] {
        // Empty set.
        let empty_sets = force_all_feasible(d, &[]);
        assert!(empty_sets.len() >= 4);
        let zero = vec![0u8; d.byte_len()];
        let mut probes = vec![zero.clone()];
        if let Some(one) = add_one(d, &zero) {
            probes.push(one);
        }
        assert_rank_agrees(d, &[], &empty_sets, &probes);

        // Singleton set.
        let single_key = if d.width() == 1 {
            vec![1u8]
        } else {
            encode_u128(5, d)
        };
        let single_sets = force_all_feasible(d, &single_key);
        assert!(single_sets.len() >= 4);
        let mut single_probes = vec![zero, single_key.clone()];
        if let Some(prev) = sub_one(&single_key) {
            single_probes.push(prev);
        }
        if let Some(next) = add_one(d, &single_key) {
            single_probes.push(next);
        }
        assert_rank_agrees(d, &[single_key], &single_sets, &single_probes);
    }
}

#[test]
fn wide_and_unaligned_projected_and_masked_layouts() {
    // 1. 1,024-bit keys with a non-byte-aligned varying span + outlier exceptions
    //    (covers Projected unaligned span, MaskedList, DenseExceptions, MaskedExceptions).
    let d1024 = Domain::new(1024).unwrap();
    let mut wide_members: Vec<Vec<u8>> = Vec::new();
    let mut low_exc = vec![0x22u8; 128];
    low_exc[0] = 0x10;
    wide_members.push(low_exc);
    for i in 0u16..64 {
        let mut k = vec![0x5au8; 128];
        // Vary 7 bits shifted left by 3 bits inside bytes 63..65 (unaligned span!).
        let shifted = (i << 3).to_be_bytes();
        k[63] = (k[63] & 0xfc) | (shifted[0] & 0x03);
        k[64] = (k[64] & 0x07) | (shifted[1] & 0xf8);
        wide_members.push(k);
    }
    wide_members.push(vec![0xffu8; 128]);
    wide_members.sort();
    wide_members.dedup();

    let sets = force_all_feasible(d1024, &wide_members.concat());
    let layouts: Vec<Layout> = sets.iter().map(AdaptiveSet::layout).collect();
    assert!(layouts.contains(&Layout::Packed));
    assert!(layouts.contains(&Layout::Projected));
    assert!(layouts.contains(&Layout::MaskedList));
    assert!(layouts.contains(&Layout::MaskedExceptions));
    assert!(layouts.contains(&Layout::DenseExceptions));

    let mut probes = vec![vec![0u8; 128], vec![0xffu8; 128], vec![0x5au8; 128]];
    for &idx in &[0usize, 1, 2, 31, 32, 64, wide_members.len() - 1] {
        let m = &wide_members[idx];
        probes.push(m.clone());
        if let Some(p) = sub_one(m) {
            probes.push(p);
        }
        if let Some(n) = add_one(d1024, m) {
            probes.push(n);
        }
        // Flip a fixed suffix bit and a fixed prefix bit.
        let mut suffix_flip = m.clone();
        suffix_flip[127] ^= 1;
        probes.push(suffix_flip);
        let mut prefix_flip = m.clone();
        prefix_flip[0] ^= 0x01;
        probes.push(prefix_flip);
    }
    assert_rank_agrees(d1024, &wide_members, &sets, &probes);

    // 2. Multi-word (>64 varying bits) MaskedList + Projected on 1,024-bit domain.
    let mut multiword: Vec<Vec<u8>> = (0u8..80)
        .map(|i| {
            let mut k = vec![0x33u8; 128];
            // Vary 10 separated bytes -> 80 varying bits (> 64, hits General scatter path).
            for b in 0..10 {
                k[10 + b * 10] = i.wrapping_mul(17).wrapping_add(b as u8);
            }
            k
        })
        .collect();
    multiword.sort();
    multiword.dedup();
    let mw_sets = force_all_feasible(d1024, &multiword.concat());
    assert!(mw_sets.iter().any(|s| s.layout() == Layout::MaskedList));
    assert!(mw_sets.iter().any(|s| s.layout() == Layout::Projected));

    let mut mw_probes = vec![vec![0u8; 128], vec![0x33u8; 128], vec![0xffu8; 128]];
    for &idx in &[0, 1, 40, multiword.len() - 1] {
        let m = &multiword[idx];
        mw_probes.push(m.clone());
        if let Some(p) = sub_one(m) {
            mw_probes.push(p);
        }
        if let Some(n) = add_one(d1024, m) {
            mw_probes.push(n);
        }
    }
    assert_rank_agrees(d1024, &multiword, &mw_sets, &mw_probes);
}

#[test]
fn clipped_sub_byte_and_odd_byte_domains_and_invalid_keys() {
    type InvalidKeys<'a> = (Domain, Vec<u128>, Vec<(&'a [u8], Error)>);
    let cases: &[InvalidKeys<'_>] = &[
        (
            // 4-bit width clipped to [0, 10)
            Domain::with_len(4, 10u64).unwrap(),
            vec![0, 2, 5, 7, 9],
            vec![
                (&[], Error::WrongLength),
                (&[0, 2], Error::WrongLength),
                (&[0x10], Error::NonzeroPadding),
                (&[0xff], Error::NonzeroPadding),
                (&[10], Error::OutOfDomain),
                (&[15], Error::OutOfDomain),
            ],
        ),
        (
            // 9-bit width clipped to [0, 300)
            Domain::with_len(9, 300u64).unwrap(),
            vec![0, 1, 128, 255, 256, 299],
            vec![
                (&[1], Error::WrongLength),
                (&[0, 0, 1], Error::WrongLength),
                (&[0x02, 0x00], Error::NonzeroPadding),
                (&[0xfe, 0xff], Error::NonzeroPadding),
                (&[0x01, 44], Error::OutOfDomain), // 300 == 0x012c
                (&[0x01, 0xff], Error::OutOfDomain),
            ],
        ),
        (
            // 72-bit width (9 bytes) clipped to 2^70 + 17
            Domain::with_len(72, Count::from_u128((1u128 << 70) + 17)).unwrap(),
            vec![
                (1u128 << 40),
                (1u128 << 40) + 3,
                (1u128 << 40) + 9,
                (1u128 << 70) + 16,
            ],
            vec![
                (&[0u8; 8], Error::WrongLength),
                (&[0u8; 10], Error::WrongLength),
                // Exactly 2^70 + 17 -> byte 0 = 0x40, byte 8 = 17
                (&[0x40, 0, 0, 0, 0, 0, 0, 0, 17], Error::OutOfDomain),
                (&[0xff; 9], Error::OutOfDomain),
            ],
        ),
        (
            // 128-bit width clipped to 2^120 + 17
            Domain::with_len(128, Count::from_u128((1u128 << 120) + 17)).unwrap(),
            vec![
                (1u128 << 112) + 2,
                (1u128 << 112) + 7,
                (1u128 << 112) + 12,
                (1u128 << 120) + 16,
            ],
            vec![
                (&[0u8; 15], Error::WrongLength),
                (&[0u8; 17], Error::WrongLength),
                // Exactly 2^120 + 17
                (
                    &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17],
                    Error::OutOfDomain,
                ),
                (&[0xff; 16], Error::OutOfDomain),
            ],
        ),
    ];

    for (d, values, invalids) in cases {
        let d = *d;
        let members: Vec<Vec<u8>> = values.iter().map(|&v| encode_u128(v, d)).collect();
        let sets = force_all_feasible(d, &members.concat());
        assert!(sets.len() >= 3);

        // Check valid member & nonmember probes.
        let mut probes = vec![vec![0u8; d.byte_len()]];
        for m in &members {
            probes.push(m.clone());
            if let Some(p) = sub_one(m) {
                probes.push(p);
            }
            if let Some(n) = add_one(d, m) {
                probes.push(n);
            }
        }
        assert_rank_agrees(d, &members, &sets, &probes);

        // Check every invalid key preserves exact domain error across every layout.
        let plain = Set::from_sorted_bytes(d, members.concat()).unwrap();
        for &(bad, expected_err) in invalids {
            assert_eq!(plain.rank_bytes(bad), Err(expected_err));
            for set in &sets {
                assert_eq!(
                    set.rank_bytes(bad),
                    Err(expected_err),
                    "layout {:?} did not preserve {expected_err:?} for {bad:02x?}",
                    set.layout()
                );
            }
        }
    }
}

#[test]
fn invalid_keys_checked_across_all_six_layouts() {
    // 71-bit width clipped to (1 << 70) + 9 -> has BOTH NonzeroPadding (top bit)
    // and OutOfDomain (>= length) and WrongLength, AND all 6 layouts feasible!
    let limit: u128 = (1u128 << 70) + 9;
    let d = Domain::with_len(71, Count::from_u128(limit)).unwrap();
    let base: u128 = 1u128 << 40;
    let mut vals: Vec<u128> = (0u128..64).map(|i| base + i * 2).collect();
    vals.push(limit - 1);
    let members: Vec<Vec<u8>> = vals.iter().map(|&v| encode_u128(v, d)).collect();
    let sets = force_all_feasible(d, &members.concat());
    let layouts: Vec<Layout> = sets.iter().map(AdaptiveSet::layout).collect();
    assert_eq!(
        layouts, ALL_LAYOUTS,
        "expected all 6 layouts to be feasible"
    );

    let at_limit = encode_u128(limit, d);
    let past_limit = encode_u128(limit + 1, d);
    let mut bad_padding = vec![0u8; 9];
    bad_padding[0] = 0x80; // bit 71 is unused padding

    let invalid_cases: &[(&[u8], Error)] = &[
        (&[], Error::WrongLength),
        (&[0u8; 8], Error::WrongLength),
        (&[0u8; 10], Error::WrongLength),
        (&bad_padding, Error::NonzeroPadding),
        (&[0xff; 9], Error::NonzeroPadding), // NonzeroPadding takes precedence over OutOfDomain
        (&at_limit, Error::OutOfDomain),
        (&past_limit, Error::OutOfDomain),
    ];

    for set in &sets {
        for &(bad, expected) in invalid_cases {
            assert_eq!(
                set.rank_bytes(bad),
                Err(expected),
                "layout {:?} returned wrong error for {bad:02x?}",
                set.layout()
            );
        }
    }
}
