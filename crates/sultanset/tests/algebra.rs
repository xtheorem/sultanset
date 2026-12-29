use sultanset::{Count, Domain, Error, Order, Rule, Set};

fn check(set: &Set, mask: u16, len: u8) {
    assert_eq!(set.cardinality().try_u64(), Ok(mask.count_ones().into()));
    for i in 0..len {
        assert_eq!(
            set.contains_bytes(&[i]),
            Ok(mask & (1 << i) != 0),
            "mask {mask}, key {i}"
        );
    }
}

fn check_order(set: &Set, mask: u16, len: u8) {
    check(set, mask, len);
    let keys: Vec<_> = (0..len)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| vec![i])
        .collect();
    let full = set.domain().all();
    assert_eq!(set.collect_members(full.clone(), keys.len()).unwrap(), keys);
    let packed = set.to_packed(keys.len()).unwrap();
    assert_eq!(packed.domain(), set.domain());
    check(&packed, mask, len);
    if !keys.is_empty() {
        assert_eq!(
            set.to_packed(keys.len() - 1).err(),
            Some(Error::OutputLimit)
        );
    }
    assert_eq!(set.select(keys.len() as u64), None);
    for (idx, key) in keys.iter().enumerate() {
        assert_eq!(set.select(idx as u64).as_ref(), Some(key));
    }
    for i in 0..=len {
        assert_eq!(
            set.rank(u64::from(i)).unwrap().try_usize(),
            Ok(keys.partition_point(|k| k[0] < i))
        );
    }
    let mut next = 0;
    let mut sum = 0;
    for run in set.runs(full).unwrap() {
        let lo = run.start.try_usize().unwrap();
        let hi = run.end.try_usize().unwrap();
        assert!(lo < hi && hi <= len as usize);
        assert!(next == 0 || lo > next);
        assert_eq!(
            keys.iter()
                .filter(|k| (lo..hi).contains(&(k[0] as usize)))
                .count(),
            hi - lo
        );
        next = hi;
        sum += hi - lo;
    }
    assert_eq!(sum, keys.len());
}

fn edited(domain: Domain, mask: u16, rule: Rule, order: Order<'_>) -> Set {
    let mut set = Set::symbolic(domain, rule, order).unwrap();
    for i in (0..domain.length().try_u64().unwrap() as u8).rev() {
        set.assign(&[i], mask & (1 << i) != 0).unwrap();
    }
    set
}

fn pair(a: &Set, b: &Set, x: u16, y: u16, len: u8) {
    assert_eq!(
        a.intersection_count(b).unwrap().try_u64(),
        Ok((x & y).count_ones().into())
    );
    check(&a.union(b).unwrap(), x | y, len);
    check(&a.intersection(b).unwrap(), x & y, len);
    check(&a.difference(b).unwrap(), x & !y, len);
    check(&a.symmetric_difference(b).unwrap(), x ^ y, len);
}

#[test]
fn all_three_bit_pairs_at_every_length() {
    for len in 0..=8u8 {
        let domain = Domain::with_len(3, u64::from(len)).unwrap();
        let universe = (1u16 << len) - 1;
        let mut sets = Vec::new();
        for mask in 0..=universe {
            let keys: Vec<_> = (0..len)
                .filter(|i| mask & (1 << i) != 0)
                .map(|i| [i])
                .collect();
            let packed = Set::packed(domain, &keys).unwrap();
            let left = edited(domain, mask, Rule::Bit(0), Order::Custom(&[2, 0, 1]));
            let right = edited(domain, mask, Rule::OddParity, Order::Natural);
            check_order(&left, mask, len);
            check_order(&right.complement(), universe ^ mask, len);
            check_order(&packed.complement(), universe ^ mask, len);
            sets.push((packed, left, right));
        }
        for (x, (packed, left, _)) in sets.iter().enumerate() {
            for (y, (other, _, right)) in sets.iter().enumerate() {
                pair(packed, other, x as u16, y as u16, len);
                pair(packed, right, x as u16, y as u16, len);
                pair(left, right, x as u16, y as u16, len);
            }
        }
    }
}

#[test]
fn edited_lists_clipped_runs_filters_and_atomic_errors() {
    let d = Domain::with_len(3, 7).unwrap();
    let keys = [[6], [3], [2], [3]];
    let mut odd = Set::rule(d, Rule::Bit(2)).unwrap();
    odd.toggle(&[3]).unwrap();
    odd.insert(&[6]).unwrap();
    for mut list in [
        Set::packed(d, &keys).unwrap(),
        Set::diagram(d, &keys, Order::Custom(&[1, 2, 0])).unwrap(),
    ] {
        let before = list.clone();
        assert_eq!(list.remove(&[3]), Ok(true));
        assert_eq!(list.remove(&[3]), Ok(false));
        assert_eq!(list.insert(&[1]), Ok(true));
        assert_eq!(list.insert(&[1]), Ok(false));
        assert_eq!(list.toggle(&[2]), Ok(false));
        assert_eq!(list.toggle(&[2]), Ok(true));
        assert_eq!(list.insert(&[7]), Err(Error::OutOfDomain));
        assert_eq!(list.assign_u64(257, false), Err(Error::OutOfDomain));
        assert_eq!(list.assign_u64(1, true), Ok(false));
        assert_eq!(list.remove(&[8]), Err(Error::NonzeroPadding));
        assert_eq!(list.toggle(&[]), Err(Error::WrongLength));
        assert_eq!(list.rank(8), Err(Error::InvalidWindow));
        assert_eq!(list.range_count(3..8), Err(Error::InvalidWindow));
        check_order(&list, 0b1000110, 7);
        let f = list.filter_by(&odd).unwrap();
        assert_eq!(f.rejected_count(), 1.into());
        assert!(f.rejected().eq([[2]]));
        assert_eq!(
            list.filter_by(&odd.complement()).unwrap().rejected_count(),
            2.into()
        );
        let neg = list.complement();
        assert_eq!(neg.filter_by(&odd).err(), Some(Error::ExpectedList));
        assert!(neg.runs(2..5).unwrap().eq([3.into()..5.into()]));
        check_order(&neg, 0b0111001, 7);
        pair(&neg, &odd.complement(), 0b0111001, 0b0011101, 7);
        pair(&odd, &list, 0b1100010, 0b1000110, 7);
        list.remove(&[1]).unwrap();
        list.insert(&[3]).unwrap();
        check_order(&list, 0b1001100, 7);
        assert_eq!(
            list.symmetric_difference(&before).unwrap().cardinality(),
            &0.into()
        );
        for other in [Domain::new(3).unwrap(), Domain::with_len(4, 7).unwrap()] {
            let b = Set::rule(other, Rule::Full).unwrap();
            assert_eq!(list.intersection_count(&b), Err(Error::WrongDomain));
            for op in [
                Set::union,
                Set::intersection,
                Set::difference,
                Set::symmetric_difference,
            ] {
                assert_eq!(op(&list, &b).err(), Some(Error::WrongDomain));
            }
        }
        check_order(&list, 0b1001100, 7);
    }
}

#[test]
fn chained_operations_with_different_bit_orders() {
    for len in 0..=16 {
        let d = Domain::with_len(4, len).unwrap();
        let a = Set::symbolic(d, Rule::EqualHalves, Order::Natural).unwrap();
        let b = Set::symbolic(d, Rule::Bit(1), Order::Custom(&[1, 3, 2, 0])).unwrap();
        let c = Set::rule(d, Rule::OddParity).unwrap();
        let mut both = a.union(&b.complement()).unwrap();
        if len > 3 {
            both.toggle(&[3]).unwrap();
        }
        let base_mask = (0..len).fold(0u16, |mask, i| {
            mask | (u16::from((i / 4 == i % 4 || i & 4 == 0) ^ (i == 3)) << i)
        });
        check_order(&both, base_mask, len as u8);
        let universe = ((1u32 << len) - 1) as u16;
        check_order(&both.complement(), !base_mask & universe, len as u8);
        let result = both
            .symmetric_difference(&c)
            .unwrap()
            .difference(&b)
            .unwrap();
        let mut mask = 0;
        for i in 0..len {
            let flag = ((i / 4 == i % 4 || i & 4 == 0) ^ (i == 3) ^ (i.count_ones() % 2 == 1))
                && i & 4 == 0;
            if flag {
                mask |= 1 << i;
            }
        }
        check_order(&result, mask, len as u8);
    }
}

#[test]
fn wide_holes_and_symbolic_intersections() {
    let d = Domain::new(1024).unwrap();
    let max = [255u8; 128];
    let mut high = [0u8; 128];
    high[0] = 128;
    let half = Count::from_be_bytes(d, &high).unwrap();
    let last = Count::from_be_bytes(d, &max).unwrap();
    let mut full = Set::rule(d, Rule::Full).unwrap();
    assert_eq!(full.to_packed(usize::MAX).err(), Some(Error::OutputLimit));
    assert_eq!(full.select(last.clone()), Some(max.to_vec()));
    full.remove(&max).unwrap();
    assert_eq!(full.cardinality(), &last);
    assert!(full.runs(d.all()).unwrap().eq([0.into()..last.clone()]));
    full.insert(&max).unwrap();
    assert_eq!(full.cardinality(), &d.length());
    let equal = Set::rule(d, Rule::EqualHalves).unwrap();
    let top = Set::rule(d, Rule::Bit(0)).unwrap();
    let mut selected = equal.intersection(&top).unwrap();
    let mut expected = [0u8; 64];
    expected[0] = 128;
    assert_eq!(selected.cardinality().to_be_bytes(), expected);
    assert_eq!(selected.rank(half.clone()), Ok(0.into()));
    let mut repeated = high;
    repeated[64] = 128;
    assert_eq!(selected.select(0), Some(repeated.to_vec()));
    assert_eq!(selected.select(selected.cardinality().clone()), None);
    selected.insert(&high).unwrap();
    selected.remove(&max).unwrap();
    assert_eq!(selected.select(0), Some(high.to_vec()));
    assert_eq!(selected.rank(d.length()).unwrap().to_be_bytes(), expected);
    let list = Set::diagram(d, &[max, high, [0; 128]], Order::Natural).unwrap();
    let diff = list.difference(&selected).unwrap();
    assert!(diff.members(d.all()).unwrap().eq([[0; 128], max]));
    let holes = list.complement().union(&selected).unwrap().complement();
    assert_eq!(holes.cardinality(), &2.into());
    assert!(holes.members(d.all()).unwrap().eq([[0; 128], max]));
    let clipped = Domain::with_len(1024, last).unwrap();
    let intersection = Set::rule(clipped, Rule::EqualHalves)
        .unwrap()
        .intersection(&Set::rule(clipped, Rule::Bit(0)).unwrap())
        .unwrap();
    expected = [255; 64];
    expected[0] = 127;
    assert_eq!(intersection.cardinality().to_be_bytes(), expected);
}
