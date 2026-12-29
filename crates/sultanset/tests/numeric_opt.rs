use sultanset::{Count, Domain, Error, Order, Rule, Set};

fn u64_key(val: u64, stride: usize) -> Vec<u8> {
    let mut out = vec![0u8; stride];
    let bytes = val.to_be_bytes();
    let used = stride.min(8);
    out[stride - used..].copy_from_slice(&bytes[8 - used..]);
    out
}

fn wide_paired_keys(n: u16) -> Vec<[u8; 128]> {
    (0..n)
        .map(|i| {
            let mut key = [0u8; 128];
            key[..2].copy_from_slice(&i.to_be_bytes());
            key[126..].copy_from_slice(&i.to_be_bytes());
            key
        })
        .collect()
}

fn check_filter_matches_packed(stock_diag: &Set, stock_packed: &Set, allowed: &Set) {
    let fd = stock_diag.filter_by(allowed).unwrap();
    let fp = stock_packed.filter_by(allowed).unwrap();
    assert_eq!(fd.rejected_count(), fp.rejected_count());
    assert_eq!(fd.counts(), fp.counts());
    // Ensure Filter::rejected iterator outlives a temporary Filter value.
    let iter_d = stock_diag.filter_by(allowed).unwrap().rejected();
    let iter_p = stock_packed.filter_by(allowed).unwrap().rejected();
    let rej_d: Vec<Vec<u8>> = iter_d.collect();
    let rej_p: Vec<Vec<u8>> = iter_p.collect();
    assert_eq!(rej_d, rej_p);
    assert!(rej_d.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn filter_list_diagram_all_orders_edits_and_allowed_kinds() {
    let d = Domain::new(1024).unwrap();
    let keys = wide_paired_keys(16);
    let extra_1 = {
        let mut k = [0u8; 128];
        k[0] = 0x80;
        k[127] = 1;
        k
    };
    let extra_2 = {
        let mut k = [0u8; 128];
        k[63] = 0x55;
        k[127] = 0xfe;
        k
    };
    let custom_order: Vec<usize> = (0..1024).rev().collect();

    let bit_last = Set::rule(d, Rule::Bit(1023)).unwrap();
    let bit_first = Set::rule(d, Rule::Bit(0)).unwrap();
    let bit_mid = Set::rule(d, Rule::Bit(512)).unwrap();
    let mut bit_edited = bit_last.clone();
    bit_edited.toggle(&keys[3]).unwrap();
    bit_edited.toggle(&keys[4]).unwrap();
    bit_edited.toggle(&extra_1).unwrap();
    let parity = Set::rule(d, Rule::OddParity).unwrap();
    let eq = Set::rule(d, Rule::EqualHalves).unwrap();
    let combined = parity
        .intersection(&Set::rule(d, Rule::Bit(3)).unwrap())
        .unwrap();
    let packed_empty = Set::packed(d, &Vec::<[u8; 128]>::new()).unwrap();
    let packed_small = Set::packed(d, &[keys[1], keys[7], extra_1]).unwrap();
    let packed_large = Set::packed(d, &wide_paired_keys(40)).unwrap();

    let allowed_sets = [
        bit_last.clone(),
        bit_last.complement(),
        bit_first,
        bit_mid,
        bit_edited.clone(),
        bit_edited.complement(),
        parity,
        eq,
        combined,
        packed_empty.clone(),
        packed_empty.complement(),
        packed_small.clone(),
        packed_small.complement(),
        packed_large.clone(),
        packed_large.complement(),
    ];

    for order in [Order::Natural, Order::Paired, Order::Custom(&custom_order)] {
        let mut diag = Set::diagram(d, &keys, order).unwrap();
        let mut packed = Set::packed(d, &keys).unwrap();
        for allowed in &allowed_sets {
            check_filter_matches_packed(&diag, &packed, allowed);
        }
        // Apply deletions and insertions to stock.
        for s in [&mut diag, &mut packed] {
            s.remove(&keys[0]).unwrap();
            s.remove(&keys[5]).unwrap();
            s.remove(&keys[15]).unwrap();
            s.insert(&extra_1).unwrap();
            s.insert(&extra_2).unwrap();
        }
        for allowed in &allowed_sets {
            check_filter_matches_packed(&diag, &packed, allowed);
        }
    }
}

#[test]
fn list_diagram_with_skipped_variables_and_full_small_cube() {
    // Power-of-two cube forces skipped variables at multiple levels.
    let d8 = Domain::new(8).unwrap();
    let cube: Vec<[u8; 1]> = (0..16u8).map(|x| [x]).collect();
    let custom = [7, 0, 6, 1, 5, 2, 4, 3];
    for order in [Order::Natural, Order::Paired, Order::Custom(&custom)] {
        let mut diag = Set::diagram(d8, &cube, order).unwrap();
        let mut packed = Set::packed(d8, &cube).unwrap();
        for bit in 0..8 {
            let rule = Set::rule(d8, Rule::Bit(bit)).unwrap();
            check_filter_matches_packed(&diag, &packed, &rule);
            check_filter_matches_packed(&diag, &packed, &rule.complement());
        }
        diag.remove(&[0]).unwrap();
        packed.remove(&[0]).unwrap();
        diag.insert(&[200]).unwrap();
        packed.insert(&[200]).unwrap();
        for bit in 0..8 {
            let rule = Set::rule(d8, Rule::Bit(bit)).unwrap();
            check_filter_matches_packed(&diag, &packed, &rule);
        }
        assert_eq!(diag.to_u64_vec(32), packed.to_u64_vec(32));
        assert_eq!(
            diag.to_packed(32).unwrap().to_u64_vec(32),
            packed.to_u64_vec(32)
        );
    }

    // Full universe list diagram (root == Ptr::one()) and empty list diagram (root == Ptr::zero()).
    let d3 = Domain::new(3).unwrap();
    let all: Vec<[u8; 1]> = (0..8u8).map(|x| [x]).collect();
    let empty: Vec<[u8; 1]> = Vec::new();
    for keys in [&all, &empty] {
        for order in [Order::Natural, Order::Custom(&[2, 0, 1])] {
            let diag = Set::diagram(d3, keys, order).unwrap();
            let packed = Set::packed(d3, keys).unwrap();
            for bit in 0..3 {
                let rule = Set::rule(d3, Rule::Bit(bit)).unwrap();
                check_filter_matches_packed(&diag, &packed, &rule);
            }
            assert_eq!(diag.to_u64_vec(8), packed.to_u64_vec(8));
        }
    }
}

#[test]
fn to_u64_vec_handles_list_diagrams_edits_overflow_and_runs() {
    // 1024-bit list diagram in paired order with keys that fit in u64.
    let d = Domain::new(1024).unwrap();
    let make_u64_key = |v: u64| {
        let mut k = [0u8; 128];
        k[120..].copy_from_slice(&v.to_be_bytes());
        k
    };
    let vals = [0u64, 1, 7, 42, 1 << 40, u64::MAX - 1, u64::MAX];
    let keys: Vec<_> = vals.iter().copied().map(make_u64_key).collect();
    let mut wide_key = [0u8; 128];
    wide_key[119] = 1; // 2^64

    let mut with_wide = keys.clone();
    with_wide.push(wide_key);

    for order in [Order::Natural, Order::Paired] {
        let diag = Set::diagram(d, &keys, order).unwrap();
        assert_eq!(diag.to_u64_vec(vals.len()).unwrap(), vals);
        assert_eq!(diag.to_u64_vec(vals.len() - 1), Err(Error::OutputLimit));

        // Wide key present -> KeyOverflow.
        let mut diag_wide = Set::diagram(d, &with_wide, order).unwrap();
        assert_eq!(diag_wide.to_u64_vec(16), Err(Error::KeyOverflow));

        // Removing the wide key leaves only u64-representable members -> must succeed.
        diag_wide.remove(&wide_key).unwrap();
        diag_wide.remove(&make_u64_key(42)).unwrap();
        diag_wide.insert(&make_u64_key(99)).unwrap();
        assert_eq!(
            diag_wide.to_u64_vec(16).unwrap(),
            vec![0, 1, 7, 99, 1 << 40, u64::MAX - 1, u64::MAX]
        );

        // Inserting a wide key via edit -> KeyOverflow again.
        diag_wide.insert(&wide_key).unwrap();
        assert_eq!(diag_wide.to_u64_vec(16), Err(Error::KeyOverflow));
    }

    // Width 64 full boundary (u64::MAX) via complement/runs path.
    let d64 = Domain::new(64).unwrap();
    let mut s64 = Set::from_u64(d64, &[u64::MAX - 2, u64::MAX]).unwrap();
    let comb64 = Set::rule(d64, Rule::Bit(0))
        .unwrap()
        .intersection(&Set::rule(d64, Rule::Bit(63)).unwrap())
        .unwrap();
    assert_eq!(comb64.to_u64_vec(10), Err(Error::OutputLimit));
    s64.insert(&u64::MAX.to_be_bytes()).unwrap();
    assert_eq!(s64.to_u64_vec(10).unwrap(), vec![u64::MAX - 2, u64::MAX]);

    // Clipped width 65 domain ending at 2^64 + 1: complement contains 2^64 -> KeyOverflow.
    let mut bound_65 = [0u8; 9];
    bound_65[0] = 1;
    bound_65[8] = 1; // 2^64 + 1
    let d65 = Domain::with_len(
        65,
        Count::from_be_bytes(Domain::new(65).unwrap(), &bound_65).unwrap(),
    )
    .unwrap();
    let mut only_high = Set::rule(d65, Rule::Bit(0)).unwrap();
    assert_eq!(only_high.cardinality(), &1.into());
    assert_eq!(only_high.to_u64_vec(1), Err(Error::KeyOverflow));
    only_high.remove(&[1, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    only_high.insert(&[0, 0, 0, 0, 0, 0, 0, 0, 5]).unwrap();
    assert_eq!(only_high.to_u64_vec(1).unwrap(), vec![5]);
}

#[test]
fn odd_parity_intersection_bit3_width_1024_select_and_rank_exact() {
    let d = Domain::new(1024).unwrap();
    let parity = Set::rule(d, Rule::OddParity).unwrap();
    let bit3 = Set::rule(d, Rule::Bit(3)).unwrap();
    let mut set = parity.intersection(&bit3).unwrap();

    // Analytic formula for the k-th member (0 <= k < 2^1019) of OddParity ∩ Bit(3):
    // Base is 2^1020 (bit 3 set, odd parity). In each pair [base + 2k, base + 2k + 1],
    // base + 2k has odd parity iff k has even popcount; otherwise base + 2k + 1 does.
    let analytic = |k: u64| -> Vec<u8> {
        let mut key = vec![0u8; 128];
        key[0] = 0x10; // Bit(3) = 2^1020
        let low = 2 * k + u64::from(k.count_ones() % 2 == 1);
        key[120..].copy_from_slice(&low.to_be_bytes());
        key
    };

    for k in [0u64, 1, 2, 3, 7, 15, 16, 12345, 65535, 100_000] {
        let expected = analytic(k);
        let got = set.select(k).unwrap();
        assert_eq!(got, expected, "select({k}) mismatch");
        assert_eq!(set.contains_bytes(&got), Ok(true));
        let end = Count::from_be_bytes(d, &got).unwrap();
        assert_eq!(set.rank(end.clone()), Ok(k.into()));
        let next = d.address(&got).unwrap().successor_bytes().unwrap();
        let next_end = Count::from_be_bytes(d, &next).unwrap();
        assert_eq!(set.rank(next_end.clone()), Ok((k + 1).into()));
        assert_eq!(set.range_count(end..next_end), Ok(1.into()));
    }

    // Check edits before, at, and after index 12345.
    let k10 = analytic(10);
    let k12345 = analytic(12345);
    let mut non_member_low = vec![0u8; 128];
    non_member_low[127] = 5; // bit 3 is 0 -> not in base
    set.insert(&non_member_low).unwrap();
    set.remove(&k10).unwrap();
    // +1 below k12345 and -1 below k12345 cancel out -> index 12345 is unchanged.
    assert_eq!(set.select(12345), Some(k12345.clone()));
    set.remove(&k12345).unwrap();
    assert_eq!(set.select(12345), Some(analytic(12346)));

    // Complement selection at index 0 and around 2^1020.
    let comp = set.complement();
    assert_eq!(comp.select(0), Some(vec![0u8; 128]));
    let end = Count::from_be_bytes(d, &k12345).unwrap();
    let comp_rank = comp.rank(end.clone()).unwrap();
    assert_eq!(
        comp_rank,
        comp.range_count(Count::from(0)..end.clone()).unwrap()
    );
    // Complement + set partition [0, end): rank(end) + comp.rank(end) == end.
    // Since set.rank(end) == 12345, comp_rank == end - 12345.
    assert_eq!(set.rank(end.clone()), Ok(12345.into()));
    let mut expected_comp = k12345.clone();
    let low_val = u64::from_be_bytes(expected_comp[120..].try_into().unwrap()) - 12345;
    expected_comp[120..].copy_from_slice(&low_val.to_be_bytes());
    assert_eq!(comp_rank, Count::from_be_bytes(d, &expected_comp).unwrap());
}

#[test]
fn rank_select_across_limb_boundaries_and_clipped_domains() {
    for w in [1, 7, 8, 9, 63, 64, 65, 127, 128, 129, 256, 512, 1023, 1024] {
        let d = Domain::new(w).unwrap();
        let stride = d.byte_len();
        let parity = Set::rule(d, Rule::OddParity).unwrap();
        let target_bit = w.saturating_sub(1).min(3);
        let bit = Set::rule(d, Rule::Bit(target_bit)).unwrap();
        let mut combined = parity.intersection(&bit).unwrap();

        // Check boundary select(0), select(last), and rank round-trips.
        if combined.cardinality() > &0.into() {
            let first = combined.select(0).unwrap();
            assert_eq!(combined.contains_bytes(&first), Ok(true));
            let first_c = Count::from_be_bytes(d, &first).unwrap();
            assert_eq!(combined.rank(first_c.clone()), Ok(0.into()));
            if let Ok(succ) = d.address(&first).unwrap().successor_bytes() {
                let succ_c = Count::from_be_bytes(d, &succ).unwrap();
                assert_eq!(combined.rank(succ_c.clone()), Ok(1.into()));
                assert_eq!(combined.range_count(first_c..succ_c), Ok(1.into()));
            }
            if combined.cardinality() > &1.into() {
                let second = combined.select(1).unwrap();
                assert!(second > first);
                let second_c = Count::from_be_bytes(d, &second).unwrap();
                assert_eq!(combined.rank(second_c), Ok(1.into()));
            }
        }
        assert_eq!(combined.select(combined.cardinality().clone()), None);

        // Toggle 0 and check complement + edits.
        let zero = vec![0u8; stride];
        combined.toggle(&zero).unwrap();
        assert_eq!(combined.select(0), Some(zero.clone()));
        let comp = combined.complement();
        if comp.cardinality() > &0.into() {
            let c0 = comp.select(0).unwrap();
            assert_eq!(comp.contains_bytes(&c0), Ok(true));
            assert_eq!(
                comp.rank(Count::from_be_bytes(d, &c0).unwrap()),
                Ok(0.into())
            );
        }

        // Clipped domain with a non-power-of-two length.
        if w >= 8 {
            let clipped = Domain::with_len(w, 137u64).unwrap();
            let p = Set::rule(clipped, Rule::OddParity).unwrap();
            let b = Set::rule(clipped, Rule::Bit(w - 3)).unwrap();
            let mut c = p.intersection(&b).unwrap();
            c.toggle(&u64_key(5, clipped.byte_len())).unwrap();
            c.toggle(&u64_key(136, clipped.byte_len())).unwrap();

            let members = c.collect_members(clipped.all(), 200).unwrap();
            assert_eq!(c.cardinality().try_usize(), Ok(members.len()));
            for (idx, key) in members.iter().enumerate() {
                assert_eq!(c.select(idx as u64).as_ref(), Some(key));
            }
            assert_eq!(c.select(members.len() as u64), None);
            for end in [0u64, 1, 5, 6, 63, 64, 65, 127, 128, 136, 137] {
                let expected = members
                    .iter()
                    .filter(|k| Count::from_be_bytes(clipped, k).unwrap() < end.into())
                    .count();
                assert_eq!(c.rank(end).unwrap().try_usize(), Ok(expected));
            }
            for (lo, hi) in [(0u64, 137), (5, 136), (17, 99), (64, 129), (136, 137)] {
                let expected = members
                    .iter()
                    .filter(|k| {
                        let v = Count::from_be_bytes(clipped, k).unwrap();
                        v >= lo.into() && v < hi.into()
                    })
                    .count();
                assert_eq!(c.range_count(lo..hi).unwrap().try_usize(), Ok(expected));
            }
        }
    }
}

#[test]
fn non_natural_combined_and_list_rank_select_and_collect_windows() {
    // Paired combined diagram: EqualHalves ∩ Bit(0) at width 1024.
    let d = Domain::new(1024).unwrap();
    let eq = Set::rule(d, Rule::EqualHalves).unwrap();
    let top = Set::rule(d, Rule::Bit(0)).unwrap();
    let mut eq_top = eq.intersection(&top).unwrap();

    // First member has bits 0 and 512 set; last member is all 1s.
    let mut first = vec![0u8; 128];
    first[0] = 0x80;
    first[64] = 0x80;
    let max = vec![0xffu8; 128];
    let mut second = first.clone();
    second[63] = 1;
    second[127] = 1;

    assert_eq!(eq_top.select(0), Some(first.clone()));
    assert_eq!(eq_top.select(1), Some(second.clone()));

    // Tiny window near 2^1024 on non-natural combined diagram.
    let max_c = Count::from_be_bytes(d, &max).unwrap();
    let mut near_max = max.clone();
    near_max[127] -= 9;
    let near_max_c = Count::from_be_bytes(d, &near_max).unwrap();
    assert_eq!(
        eq_top
            .collect_members(near_max_c.clone()..d.length(), 1)
            .unwrap(),
        vec![max.clone()]
    );
    assert_eq!(
        eq_top.collect_members(near_max_c.clone()..d.length(), 0),
        Err(Error::OutputLimit)
    );
    assert_eq!(
        eq_top
            .collect_members(near_max_c.clone()..max_c.clone(), 0)
            .unwrap(),
        Vec::<Vec<u8>>::new()
    );

    // Edit inside the tiny window near 2^1024.
    eq_top.insert(&near_max).unwrap();
    assert_eq!(
        eq_top
            .collect_members(near_max_c.clone()..d.length(), 2)
            .unwrap(),
        vec![near_max.clone(), max.clone()]
    );
    assert_eq!(
        eq_top.collect_members(near_max_c.clone()..d.length(), 1),
        Err(Error::OutputLimit)
    );

    // Oversized output on a huge non-natural window must reject without unbounded work.
    assert_eq!(
        eq_top.collect_members(d.all(), usize::MAX),
        Err(Error::OutputLimit)
    );
    let mut half = [0u8; 128];
    half[0] = 0x80;
    let half_c = Count::from_be_bytes(d, &half).unwrap();
    assert_eq!(
        eq_top.collect_members(half_c.clone()..max_c.clone(), usize::MAX),
        Err(Error::OutputLimit)
    );
    assert_eq!(
        eq_top.collect_members(half_c..max_c, 100),
        Err(Error::OutputLimit)
    );

    // Non-natural list diagram (and its complement) rank, select, collect_members.
    let keys = wide_paired_keys(16);
    let mut diag = Set::diagram(d, &keys, Order::Paired).unwrap();
    let mut packed = Set::packed(d, &keys).unwrap();
    for s in [&mut diag, &mut packed] {
        s.remove(&keys[4]).unwrap();
        s.insert(&near_max).unwrap();
    }
    for idx in 0..=16u64 {
        assert_eq!(diag.select(idx), packed.select(idx));
    }
    for k in [
        keys[0].as_slice(),
        keys[4].as_slice(),
        keys[8].as_slice(),
        near_max.as_slice(),
    ] {
        let c = Count::from_be_bytes(d, k).unwrap();
        assert_eq!(diag.rank(c.clone()), packed.rank(c));
    }
    let start_c = Count::from_be_bytes(d, &keys[2]).unwrap();
    let end_c = Count::from_be_bytes(d, &keys[10]).unwrap();
    assert_eq!(
        diag.range_count(start_c.clone()..end_c.clone()),
        packed.range_count(start_c.clone()..end_c.clone())
    );
    assert_eq!(
        diag.collect_members(start_c.clone()..end_c.clone(), 20)
            .unwrap(),
        packed
            .collect_members(start_c.clone()..end_c.clone(), 20)
            .unwrap()
    );
    assert_eq!(
        diag.collect_members(start_c..end_c, 2),
        Err(Error::OutputLimit)
    );

    // Complement of non-natural list diagram and inverted packed set.
    let diag_c = diag.complement();
    let packed_c = packed.complement();
    for idx in [0u64, 1, 2, 100] {
        assert_eq!(diag_c.select(idx), packed_c.select(idx));
    }
    assert_eq!(
        diag_c
            .collect_members(near_max_c.clone()..d.length(), 20)
            .unwrap(),
        packed_c
            .collect_members(near_max_c.clone()..d.length(), 20)
            .unwrap()
    );
    assert_eq!(
        diag_c.collect_members(near_max_c..d.length(), 2),
        Err(Error::OutputLimit)
    );
    assert_eq!(
        diag_c.collect_members(d.all(), usize::MAX),
        Err(Error::OutputLimit)
    );
}

#[test]
fn full_end_partial_window_on_byte_aligned_non_natural_list() {
    // Regression: window.end == 2^w at byte-aligned width 8 must not panic in Count::key(1).
    let d8 = Domain::new(8).unwrap();
    let keys: Vec<[u8; 1]> = [0u8, 5, 10, 200, 255].into_iter().map(|v| [v]).collect();
    let mut diag = Set::diagram(d8, &keys, Order::Paired).unwrap();
    let mut packed = Set::packed(d8, &keys).unwrap();
    diag.toggle(&[10]).unwrap();
    packed.toggle(&[10]).unwrap();
    diag.toggle(&[128]).unwrap();
    packed.toggle(&[128]).unwrap();

    for lo in [0u64, 1, 5, 128, 255] {
        assert_eq!(
            diag.collect_members(lo..256, 256).unwrap(),
            packed.collect_members(lo..256, 256).unwrap()
        );
        assert_eq!(
            diag.complement().collect_members(lo..256, 256).unwrap(),
            packed.complement().collect_members(lo..256, 256).unwrap()
        );
        assert_eq!(diag.range_count(lo..256), packed.range_count(lo..256));
    }
}

#[test]
fn inverted_packed_and_constant_rule_select_matches_oracle() {
    for w in [1, 3, 8, 9] {
        let len = (1u64 << w) - u64::from(w > 1);
        let d = Domain::with_len(w, len).unwrap();
        let stride = d.byte_len();
        let holes: Vec<u64> = (0..len).step_by(3).collect();
        let inv_packed = Set::from_u64(d, &holes).unwrap().complement();
        let mut full_edited = Set::rule(d, Rule::Full).unwrap();
        for &h in &holes {
            full_edited.remove(&u64_key(h, stride)).unwrap();
        }
        let expected: Vec<Vec<u8>> = (0..len)
            .filter(|x| !holes.contains(x))
            .map(|x| u64_key(x, stride))
            .collect();
        assert_eq!(inv_packed.cardinality().try_usize(), Ok(expected.len()));
        assert_eq!(full_edited.cardinality().try_usize(), Ok(expected.len()));
        for (i, key) in expected.iter().enumerate() {
            assert_eq!(inv_packed.select(i as u64).as_ref(), Some(key));
            assert_eq!(full_edited.select(i as u64).as_ref(), Some(key));
        }
        assert_eq!(inv_packed.select(expected.len() as u64), None);
        assert_eq!(full_edited.select(expected.len() as u64), None);
    }
}
