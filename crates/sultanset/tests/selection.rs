use sultanset::{
    Domain, Error, Set,
    adaptive::{AdaptiveSet, Decision, Layout, Options, Search},
};

fn check(d: Domain, bytes: &[u8], options: Options) -> AdaptiveSet {
    let (a, r) = AdaptiveSet::from_sorted_bytes_explained(d, bytes.to_vec(), options).unwrap();
    assert_eq!(r.domain, d);
    assert_eq!(r.members, bytes.len() / d.byte_len());
    assert_eq!(r.layout, a.layout());
    assert_eq!(r.retained_bytes, a.retained_bytes());
    assert_eq!(r.input_capacity, bytes.len());
    assert_eq!(
        r.peak_bytes,
        bytes.len()
            + if r.layout == Layout::Packed {
                0
            } else {
                r.retained_bytes
            }
    );
    assert!(r.peak_bytes <= options.max_bytes);
    assert!(a.iter().flatten().eq(bytes.iter().copied()));
    assert_eq!(a.to_sorted_bytes(r.members).unwrap(), bytes);
    if r.members > 0 {
        assert_eq!(a.to_sorted_bytes(r.members - 1), Err(Error::OutputLimit));
    }
    assert_eq!(
        r.gap_bytes(),
        (options.search == Search::Exceptions).then_some(0)
    );
    let mut feasible = vec![];
    for (i, c) in r.offers().iter().enumerate() {
        if c.decision == Decision::SearchLimit {
            continue;
        }
        let trial = Options {
            force: Some(c.layout),
            ..options
        };
        let forced = AdaptiveSet::from_sorted_bytes_explained(d, bytes.to_vec(), trial);
        match c.decision {
            Decision::PeakLimit | Decision::NoProposal | Decision::TooLarge => {
                assert_eq!(forced.unwrap_err(), Error::Capacity);
                if c.decision == Decision::PeakLimit {
                    assert!(c.bytes.unwrap() > options.max_bytes - bytes.len());
                }
            }
            _ => {
                let (b, report) = forced.unwrap();
                assert_eq!(report.gap_bytes(), None);
                assert_eq!(c.bytes, Some(b.retained_bytes()));
                assert!(b.iter().flatten().eq(bytes.iter().copied()));
                assert_eq!(a.overlap(&b).as_ref(), Ok(a.cardinality()));
                feasible.push((b.retained_bytes(), i));
            }
        }
    }
    let (cost, chosen) = *feasible.iter().min().unwrap();
    assert_eq!(r.offers()[chosen].layout, a.layout());
    for (price, i) in feasible {
        assert_eq!(
            r.offers()[i].decision,
            if i == chosen {
                Decision::Selected
            } else if price == cost {
                Decision::Tie
            } else {
                Decision::Larger
            }
        );
    }
    a
}

#[test]
fn all_small_prices_and_limits() {
    let d = Domain::with_len(17, 8).unwrap();
    for subset in 0..256u32 {
        let raw: Vec<u8> = (0..8)
            .filter(|i| subset >> i & 1 != 0)
            .flat_map(|i| [0, 0, i])
            .collect();
        let n = subset.count_ones() as usize;
        let varying = raw
            .as_chunks::<3>()
            .0
            .iter()
            .fold(0, |mask, x| mask | (x[2] ^ raw[2]));
        let bits = varying.count_ones() as usize;
        let steps = if bits == 0 {
            0
        } else {
            std::mem::size_of::<[u64; 7]>() + std::mem::align_of::<u64>()
        };
        let expected = [
            3 * n,
            3 + n,
            3 + steps + n * bits.div_ceil(8),
            3 + steps + (1usize << bits).div_ceil(8),
        ];
        let (_, r) =
            AdaptiveSet::from_sorted_bytes_explained(d, raw.clone(), Options::default()).unwrap();
        for (c, size) in r.offers().iter().zip(expected) {
            assert_eq!(c.bytes, Some(size));
        }
        // A dropped varying bit loses at least one three-byte key, while
        // two or more remaining members still need at least one bitmap byte.
        // A constant core holds at most one key, below half for n >= 3.
        assert!(
            r.offers()[4..]
                .iter()
                .all(|c| c.decision == Decision::NoProposal)
        );
        for extra in [0, 3 + n, 256] {
            check(
                d,
                &raw,
                Options {
                    max_bytes: raw.len() + extra,
                    ..Options::default()
                },
            );
        }
    }
}

#[test]
fn exceptional_cores_and_exact_peak() {
    let d = Domain::new(64).unwrap();
    let inventory = |fixed: u64| {
        let mut xs: Vec<_> = (0..4096).map(|i| (i << 32) | fixed).collect();
        xs.extend([(100 << 32) | (fixed ^ 1), (303 << 32) | 2]);
        xs.sort();
        xs.into_iter()
            .flat_map(u64::to_be_bytes)
            .collect::<Vec<_>>()
    };
    let raw = inventory(0);
    let limited = Options {
        max_bytes: raw.len() + 8192,
        ..Default::default()
    };
    let a = check(d, &raw, limited);
    let b = check(d, &inventory(1), limited);
    assert_eq!(a.layout(), Layout::DenseExceptions);
    // Two cross-core hits and one exception/exception hit.
    assert_eq!(a.overlap(&b).unwrap(), 3.into());
    assert_eq!(b.overlap(&a).unwrap(), 3.into());
    let peak = raw.len() + a.retained_bytes();
    assert_eq!(
        check(
            d,
            &raw,
            Options {
                max_bytes: peak,
                ..limited
            }
        )
        .layout(),
        a.layout()
    );
    assert_eq!(
        check(
            d,
            &raw,
            Options {
                max_bytes: peak - 1,
                ..limited
            }
        )
        .layout(),
        Layout::Packed
    );
    for search in [Search::Packed, Search::Span, Search::Masks] {
        assert_eq!(
            check(d, &raw, Options { search, ..limited }).layout(),
            if search == Search::Masks {
                Layout::Dense
            } else {
                Layout::Packed
            }
        );
    }
    assert_eq!(a.to_packed(4097).err(), Some(Error::OutputLimit));
    let mut edited = a.to_packed(4098).unwrap();
    assert_eq!(edited.assign(&[1], false), Err(Error::WrongLength));
    for value in [(100u64 << 32) | 1, (303 << 32) | 2] {
        assert!(edited.assign_u64(value, false).unwrap());
        assert!(a.contains_bytes(&value.to_be_bytes()).unwrap());
    }
    let clean = edited
        .packed_keys()
        .unwrap()
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(check(d, &clean, limited).layout(), Layout::Dense);
    let other = Set::from_u64(d, &[0, 1, 2, 3]).unwrap();
    assert_eq!(
        a.intersection_count(&other.complement()).unwrap(),
        4097.into()
    );
}

#[test]
fn incompatible_and_unrepresentable() {
    let d = Domain::new(1024).unwrap();
    let raw = [[0; 128], [255; 128]].concat();
    let (a, r) = AdaptiveSet::from_sorted_bytes_explained(d, raw, Options::default()).unwrap();
    assert_eq!(r.offers()[3].decision, Decision::TooLarge);
    let b = check(Domain::new(1023).unwrap(), &[], Options::default());
    assert_eq!(a.overlap(&b), Err(Error::WrongDomain));
    assert_eq!(
        a.members(std::ops::Range { start: 2, end: 1 }).err(),
        Some(Error::InvalidWindow)
    );
}

#[test]
fn scattered_and_dirty_pairs_cover_each_probe_strategy() {
    let d = Domain::new(257).unwrap();
    let mut cases = Vec::new();
    for (n, tag, shift) in [
        (32u32, 0u8, 0),
        (4096, 0, 0),
        (4096, 1, 0),
        (4096, 0, 1),
        (2048, 0, 0),
    ] {
        let mut keys = std::collections::BTreeSet::new();
        for i in 0..n {
            let mut key = [0; 33];
            key[32] = tag;
            for b in 0..12 {
                key[1 + 2 * b + shift] = ((i >> b) & 1) as u8;
            }
            keys.insert(key);
        }
        keys.insert([0; 33]);
        let mut extra = [0; 33];
        extra[0] = 1;
        keys.insert(extra);
        let raw: Vec<_> = keys.iter().flatten().copied().collect();
        let ordinary = Set::from_sorted_bytes(d, raw.clone()).unwrap();
        for force in [
            None,
            Some(Layout::MaskedList),
            Some(Layout::MaskedExceptions),
            Some(Layout::DenseExceptions),
        ] {
            let imported = AdaptiveSet::from_sorted_bytes(
                d,
                raw.clone(),
                Options {
                    force,
                    max_bytes: raw.len() * 3 + 4096,
                    ..Default::default()
                },
            );
            if matches!(
                force,
                Some(Layout::MaskedExceptions | Layout::DenseExceptions)
            ) && matches!(imported, Err(Error::Capacity))
            {
                continue;
            }
            let set = imported.unwrap();
            assert!(set.iter().eq(keys.iter().copied()));
            cases.push((keys.clone(), ordinary.clone(), set));
        }
    }
    assert!(
        cases
            .iter()
            .any(|(_, _, s)| s.layout() == Layout::MaskedExceptions)
    );
    assert!(
        cases
            .iter()
            .any(|(_, _, s)| s.layout() == Layout::DenseExceptions)
    );
    for (x, _, a) in &cases {
        for (y, p, b) in &cases {
            let n = x.intersection(y).count() as u64;
            assert_eq!(a.overlap(b).unwrap(), n.into());
            assert_eq!(a.intersection_count(p).unwrap(), n.into());
            assert_eq!(
                a.intersection_count(&p.complement()).unwrap(),
                (x.len() as u64 - n).into()
            );
        }
    }
}

#[test]
fn recover_original_allocation_and_reason() {
    let d = Domain::new(64).unwrap();
    let mut raw = Vec::with_capacity(100000);
    raw.extend(1u64.to_be_bytes());
    let ptr = raw.as_ptr();
    for (force, max_bytes, reason) in [
        (None, 99999, None),
        (Some(Layout::Projected), 100000, Some(Decision::PeakLimit)),
        (
            Some(Layout::DenseExceptions),
            usize::MAX,
            Some(Decision::NoProposal),
        ),
    ] {
        let failure = AdaptiveSet::try_import(
            d,
            raw,
            Options {
                force,
                max_bytes,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(failure.error, Error::Capacity);
        assert_eq!(failure.decision, reason);
        raw = failure.input;
        assert_eq!(raw.as_ptr(), ptr);
        assert_eq!(raw.capacity(), 100000);
        assert_eq!(raw, 1u64.to_be_bytes());
    }
    let (_, r) = AdaptiveSet::try_import(d, raw, Options::default()).unwrap();
    assert_eq!(r.retained_bytes, 100000);
    assert_eq!(r.offers()[2].decision, Decision::Tie);
    let wide = [[0; 8], [255; 8]].concat();
    let refused = AdaptiveSet::try_import(
        d,
        wide,
        Options {
            force: Some(Layout::Dense),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(refused.decision, Some(Decision::TooLarge));
    let invalid = AdaptiveSet::try_import(
        d,
        vec![7],
        Options {
            max_bytes: 0,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(invalid.input, vec![7]);
    assert_eq!(invalid.error, Error::WrongLength);
}

#[test]
fn smallest_offer_is_not_the_smallest_mask() {
    // Two prefixes that differ in 20 scattered bits, over 16 free low bits. The
    // rarer prefix holds 40% of the keys, too many for the rare-bit search.
    // Until M17 this chose a list 9,808 bytes above a mask it never offered.
    let d = Domain::new(64).unwrap();
    let raw: Vec<_> = [(0u64, 6000u64), (0x55_5555_5555 << 16, 4000)]
        .into_iter()
        .flat_map(|(prefix, n)| (0..n).map(move |i| prefix | (i * 65535 / (n - 1))))
        .flat_map(u64::to_be_bytes)
        .collect();
    let (set, r) = AdaptiveSet::try_import(d, raw.clone(), Options::default()).unwrap();
    assert_eq!(r.layout, Layout::DenseExceptions);
    assert!(r.is_smallest_offer());
    assert_eq!(r.gap_bytes(), Some(0));
    let exact = r.offers()[2].bytes.unwrap();
    // Same template and step, but only the 16 low bits vary in the core.
    let fixed = exact - 10_000 * 5;
    let split = fixed + (1 << 16) / 8 + 4000 * 8;
    assert_eq!(exact - split, 9808);
    assert_eq!(r.offers()[5].bytes, Some(split));
    assert_eq!(r.offers()[5].exceptions, 4000);
    assert_eq!(r.offers()[4].bytes, Some(fixed + 6000 * 2 + 4000 * 8));
    assert_eq!(r.retained_bytes, split);
    assert_eq!(set.to_sorted_bytes(10_000).unwrap(), raw);

    // The same split below 40 unrelated bits. Until M18 classes were looked
    // for under the 32 highest frequently changing bits only, and this stayed
    // packed at 80,000 bytes.
    let mut state = 17u64;
    let mut hidden: Vec<u64> = (0..10_000u64)
        .map(|i| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let prefix = if i % 5 < 3 { 0 } else { 0xf_ffff };
            (z >> 24) << 24 | prefix << 4 | (z & 15)
        })
        .collect();
    hidden.sort_unstable();
    hidden.dedup();
    assert_eq!(hidden.len(), 10_000);
    let bytes: Vec<u8> = hidden.iter().flat_map(|x| x.to_be_bytes()).collect();
    let (set, r) = AdaptiveSet::try_import(d, bytes.clone(), Options::default()).unwrap();
    // 44 free bits in six bytes for 6,000 keys, and 4,000 keys whole.
    let split = 8 + (r.offers()[2].bytes.unwrap() - 80_008) + 6000 * 6 + 4000 * 8;
    assert_eq!(split, 68_072);
    assert_eq!(r.offers()[4].bytes, Some(split));
    assert_eq!(r.offers()[4].exceptions, 4000);
    assert!(r.retained_bytes <= split);
    assert!(r.is_smallest_offer());
    assert_eq!(set.to_sorted_bytes(10_000).unwrap(), bytes);
    for key in hidden.iter().step_by(7) {
        assert!(set.contains_bytes(&key.to_be_bytes()).unwrap());
        // One bit of the hidden prefix, which no key has on its own.
        assert!(!set.contains_bytes(&(key ^ 1 << 9).to_be_bytes()).unwrap());
    }

    // Every inconclusive report withholds the claim.
    for options in [
        Options {
            search: Search::Masks,
            ..Options::default()
        },
        Options {
            force: Some(Layout::MaskedList),
            ..Options::default()
        },
    ] {
        let (_, r) = AdaptiveSet::try_import(d, raw.clone(), options).unwrap();
        assert_eq!(r.layout, Layout::MaskedList);
        assert!(!r.is_smallest_offer());
        assert_eq!(r.gap_bytes(), None);
    }
}
