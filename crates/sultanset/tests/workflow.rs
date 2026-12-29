use std::ops::ControlFlow;
use sultanset::{Count, Domain, Error, Order, Rule, Set};

fn bytes(x: u64) -> Vec<u8> {
    vec![x as u8]
}

fn check_windows(set: &Set, keys: &[u64], len: u64) {
    let d = set.domain();
    assert_eq!(set.cardinality().try_usize(), Ok(keys.len()));
    for x in 0..len {
        assert_eq!(set.contains_bytes(&bytes(x)), Ok(keys.contains(&x)));
    }
    let full = set.collect_members(d.all(), keys.len()).unwrap();
    for (i, &key) in keys.iter().enumerate() {
        assert_eq!(set.select(i as u64), Some(bytes(key)));
    }
    assert_eq!(set.select(keys.len() as u64), None);
    assert!(full.iter().cloned().eq(keys.iter().copied().map(bytes)));
    let restored = Set::packed(d, &full).unwrap();
    assert!(restored.members(d.all()).unwrap().eq(full));
    for lo in 0..=len {
        assert_eq!(
            set.rank(lo).unwrap().try_usize(),
            Ok(keys.partition_point(|&k| k < lo))
        );
        for hi in lo..=len {
            let expected: Vec<_> = (lo..hi).filter(|v| keys.contains(v)).map(bytes).collect();
            assert_eq!(
                set.range_count(lo..hi).unwrap().try_usize(),
                Ok(expected.len())
            );
            let mut runs = Vec::new();
            let mut i = lo;
            while i < hi {
                if keys.contains(&i) {
                    let start = i;
                    while i < hi && keys.contains(&i) {
                        i += 1;
                    }
                    runs.push(Count::from(start)..Count::from(i));
                } else {
                    i += 1;
                }
            }
            assert_eq!(set.runs(lo..hi).unwrap().collect::<Vec<_>>(), runs);
            assert_eq!(
                set.collect_members(lo..hi, expected.len()).unwrap(),
                expected
            );
            if !expected.is_empty() {
                assert_eq!(
                    set.collect_members(lo..hi, expected.len() - 1),
                    Err(Error::OutputLimit)
                );
            }
        }
    }
}

#[test]
fn every_three_bit_set_length_window_and_filter() {
    for len in 0..=8 {
        let d = Domain::with_len(3, len).unwrap();
        let allowed = Set::symbolic(d, Rule::Bit(2), Order::Custom(&[2, 0, 1])).unwrap();
        for mask in 0..1u16 << len {
            let keys: Vec<_> = (0..len).filter(|x| mask & (1 << x) != 0).collect();
            let input: Vec<_> = keys
                .iter()
                .rev()
                .flat_map(|&x| [bytes(x), bytes(x)])
                .collect();
            for stock in [
                Set::packed(d, &input).unwrap(),
                Set::diagram(d, &input, Order::Custom(&[2, 0, 1])).unwrap(),
            ] {
                check_windows(&stock, &keys, len);
                let filter = stock.filter_by(&allowed).unwrap();
                let expected: Vec<_> = keys
                    .iter()
                    .filter(|&&x| x % 2 == 0)
                    .map(|&x| bytes(x))
                    .collect();
                let counts = filter.counts();
                assert_eq!(filter.rejected_count(), counts.rejected);
                let common = keys.len() - expected.len();
                assert_eq!(counts.overlap.try_usize(), Ok(common));
                assert_eq!(counts.rejected.try_usize(), Ok(expected.len()));
                assert_eq!(counts.allowed_absent.try_u64(), Ok(len / 2 - common as u64));
                assert!(filter.rejected().eq(expected));
            }
        }
        for (rule, expected) in [
            (Rule::Empty, 0u8),
            (Rule::Full, 255),
            (Rule::Bit(0), 240),
            (Rule::Bit(1), 204),
            (Rule::Bit(2), 170),
            (Rule::OddParity, 150),
        ] {
            let keys: Vec<_> = (0..len).filter(|x| expected & (1 << x) != 0).collect();
            check_windows(
                &Set::symbolic(d, rule, Order::Custom(&[1, 2, 0])).unwrap(),
                &keys,
                len,
            );
        }
    }
}

#[test]
fn non_byte_domain_crosses_a_byte_boundary() {
    let d = Domain::with_len(9, 257).unwrap();
    let keys = [256u16, 254, 255, 254].map(u16::to_be_bytes);
    let high = Set::rule(d, Rule::Bit(0)).unwrap();
    let explicit = Set::from_u64(d, &[256]).unwrap();
    for s in [
        Set::from_u64(d, &[256, 254, 255, 254]).unwrap(),
        Set::packed(d, &keys).unwrap(),
        Set::diagram(d, &keys, Order::Natural).unwrap(),
    ] {
        assert!(s.runs(d.all()).unwrap().eq([254.into()..257.into()]));
        assert!(s.runs(255..257).unwrap().eq([255.into()..257.into()]));
        for allow in [&high, &explicit] {
            let f = s.filter_by(allow).unwrap();
            assert_eq!(f.rejected_count(), 2.into());
            assert!(f.rejected().eq([[0, 254], [0, 255]]));
        }
    }
}

#[test]
fn truncated_equality_uses_numeric_order() {
    for len in 0..=16 {
        let domain = Domain::with_len(4, len).unwrap();
        let keys: Vec<_> = (0..len).filter(|x| x / 4 == x % 4).collect();
        for order in [Order::Natural, Order::Paired, Order::Custom(&[2, 3, 1, 0])] {
            check_windows(
                &Set::symbolic(domain, Rule::EqualHalves, order).unwrap(),
                &keys,
                len,
            );
        }
    }
}

#[test]
fn inventory() {
    let d = Domain::with_len(64, 1000).unwrap();
    let stock = Set::from_u64(d, &[9, 7, 8, 9, 999]).unwrap();
    let rule = Set::rule(d, Rule::Bit(63)).unwrap();
    assert!(
        stock
            .members(d.all())
            .unwrap()
            .eq([7, 8, 9, 999].map(u64::to_be_bytes))
    );
    assert!(
        stock
            .runs(d.all())
            .unwrap()
            .eq([7.into()..10.into(), 999.into()..1000.into()])
    );
    assert_eq!(rule.cardinality().try_u64(), Ok(500));
    let f = stock.filter_by(&rule).unwrap();
    assert!(f.rejected().eq([8u64.to_be_bytes()]));
    let c = f.counts();
    assert_eq!(
        (c.rejected, c.overlap, c.allowed_absent),
        (1.into(), 3.into(), 497.into())
    );
    assert_eq!(
        d.address(&999u64.to_be_bytes()).unwrap().successor_bytes(),
        Err(Error::AddressOverflow)
    );
    assert_eq!(Set::from_u64(d, &[7, 1000]).err(), Some(Error::OutOfDomain));
}

#[test]
fn full_width_endpoints_sparse_gaps_and_early_stop() {
    let d = Domain::new(1024).unwrap();
    let full = Set::rule(d, Rule::Full).unwrap();
    assert!(full.runs(d.all()).unwrap().eq([d.all()]));
    assert_eq!(
        full.collect_members(d.all(), usize::MAX),
        Err(Error::OutputLimit)
    );
    assert_eq!(
        full.members(d.all())
            .unwrap()
            .try_for_each(ControlFlow::Break::<_, ()>),
        ControlFlow::Break(vec![0; 128])
    );
    let max = Count::from_be_bytes(d, &[255; 128]).unwrap();
    assert_eq!(
        full.collect_members(max.clone()..d.length(), 1).unwrap(),
        [vec![255; 128]]
    );
    let eq = Set::rule(d, Rule::EqualHalves).unwrap();
    assert_eq!(
        eq.collect_members(max.clone()..d.length(), 1).unwrap(),
        [vec![255; 128]]
    );
    let mut first = vec![0; 128];
    first[63] = 1;
    first[127] = 1;
    assert!(
        eq.members(d.all())
            .unwrap()
            .take(2)
            .eq([vec![0; 128], first])
    );
    let shorter = Domain::with_len(1024, max.clone()).unwrap();
    let short_eq = Set::rule(shorter, Rule::EqualHalves).unwrap();
    assert_eq!(short_eq.cardinality().to_be_bytes(), vec![255; 64]);
    assert_eq!(
        short_eq.contains_bytes(&[255; 128]),
        Err(Error::OutOfDomain)
    );
    let stock = Set::from_u64(d, &[0, 0, 1]).unwrap();
    let f = stock.filter_by(&eq).unwrap();
    assert_eq!(f.counts().allowed_absent.to_be_bytes(), vec![255; 64]);
    assert_eq!(f.rejected().count(), 1);
    assert_eq!(stock.filter_by(&short_eq).err(), Some(Error::WrongDomain));
    let empty = Set::rule(d, Rule::Empty).unwrap();
    assert_eq!(empty.members(d.all()).unwrap().next(), None);
}

#[test]
fn reject_incompatible_domains_bad_endpoints_and_invalid_stock() {
    let d = Domain::with_len(3, 5).unwrap();
    assert_eq!(Domain::with_len(3, 8), Domain::new(3));
    assert_eq!(Domain::with_len(3, 9), Err(Error::CountOutOfRange));
    assert_eq!(Count::from_be_bytes(d, &[6]), Err(Error::CountOutOfRange));
    assert_eq!(
        Set::diagram(d, &[[1], [5]], Order::Natural).err(),
        Some(Error::OutOfDomain)
    );
    assert_eq!(Set::from_u64(d, &[256]).err(), Some(Error::OutOfDomain));
    let s = Set::from_u64(d, &[1, 2, 3]).unwrap();
    assert_eq!(
        s.runs(std::ops::Range { start: 4, end: 3 }).err(),
        Some(Error::InvalidWindow)
    );
    assert_eq!(s.members(0..6).err(), Some(Error::InvalidWindow));
    assert_eq!(s.collect_members(6..6, 0), Err(Error::InvalidWindow));
    for other in [Domain::new(3).unwrap(), Domain::with_len(4, 5).unwrap()] {
        assert_eq!(
            s.contains(other.address(&[1]).unwrap()),
            Err(Error::WrongDomain)
        );
        let rule = Set::rule(other, Rule::Full).unwrap();
        assert_eq!(s.filter_by(&rule).err(), Some(Error::WrongDomain));
    }
    assert_eq!(
        Set::rule(d, Rule::Full).unwrap().filter_by(&s).err(),
        Some(Error::ExpectedList)
    );
}
