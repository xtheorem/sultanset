use std::collections::BTreeSet;
use sultanset::{Count, Domain, Error, Order, Rule, Set};

fn power(exponent: usize) -> Vec<u8> {
    let mut bytes = vec![0; exponent / 8 + 1];
    bytes[0] = 1 << (exponent % 8);
    bytes
}

#[test]
fn every_width_and_count_boundary() {
    for w in 1..=1024 {
        let domain = Domain::new(w).unwrap();
        let n = power(w);
        let mut above = n.clone();
        *above.last_mut().unwrap() += 1;
        let mut max = vec![255; w.div_ceil(8)];
        max[0] >>= 8 * max.len() - w;
        let zero = vec![0; max.len()];
        let mut previous = max.clone();
        *previous.last_mut().unwrap() -= 1;
        for key in [&zero, &previous, &max] {
            assert_eq!(domain.address(key).unwrap().as_bytes(), key);
        }
        assert_eq!(
            domain
                .address(&previous)
                .unwrap()
                .successor_bytes()
                .unwrap(),
            max
        );
        assert_eq!(
            domain.address(&max).unwrap().successor_bytes(),
            Err(Error::AddressOverflow)
        );
        let full = Count::from_be_bytes(domain, &n).unwrap();
        assert_eq!(full.to_be_bytes(), n);
        assert_eq!(
            Count::from_be_bytes(domain, &above),
            Err(Error::CountOutOfRange)
        );
        if w >= usize::BITS as usize {
            assert_eq!(full.try_usize(), Err(Error::CountOverflow));
        } else {
            assert_eq!(full.try_usize(), Ok(1usize << w));
        }
        let keys = [&max, &zero, &max];
        for set in [
            Set::packed(domain, &keys).unwrap(),
            Set::diagram(domain, &keys, Order::Natural).unwrap(),
        ] {
            assert_eq!(set.cardinality().try_usize(), Ok(2));
            assert_eq!(set.contains_bytes(&max), Ok(true));
            assert_eq!(set.contains_bytes(&zero), Ok(true));
            assert_eq!(set.contains_bytes(&previous), Ok(w == 1));
        }
    }
}

#[test]
fn every_small_set() {
    for w in 1..=3 {
        let d = Domain::new(w).unwrap();
        let order: Vec<_> = (1..w).chain([0]).collect();
        let n = 1usize << w;
        for mask in 0usize..1 << n {
            let keys: Vec<_> = (0..n)
                .rev()
                .filter(|i| mask & (1 << i) != 0)
                .flat_map(|i| [[i as u8]; 2])
                .collect();
            for set in [
                Set::packed(d, &keys).unwrap(),
                Set::diagram(d, &keys, Order::Natural).unwrap(),
                Set::diagram(d, &keys, Order::Custom(&order)).unwrap(),
            ] {
                assert_eq!(
                    set.cardinality().try_usize(),
                    Ok(mask.count_ones() as usize)
                );
                for x in 0..n {
                    assert_eq!(
                        set.contains_bytes(&[x as u8]),
                        Ok(mask & (1 << x) != 0),
                        "width {w}, mask {mask}, key {x}"
                    );
                }
            }
        }
    }
}

#[test]
fn arithmetic_rules_for_every_small_address() {
    for w in 4..=12 {
        let d = Domain::new(w).unwrap();
        let order: Vec<_> = (1..w).chain([0]).collect();
        let encode = |x: u16| x.to_be_bytes()[2 - w.div_ceil(8)..].to_vec();
        for rule in [
            Rule::Full,
            Rule::Empty,
            Rule::Bit(1),
            Rule::OddParity,
            Rule::EqualHalves,
        ] {
            if w % 2 != 0 && matches!(rule, Rule::EqualHalves) {
                continue;
            }
            let expected = |x: u16| match rule {
                Rule::Full => true,
                Rule::Empty => false,
                Rule::Bit(_) => x & (1 << (w - 2)) != 0,
                Rule::OddParity => x.count_ones() % 2 == 1,
                Rule::EqualHalves => x >> (w / 2) == x & ((1 << (w / 2)) - 1),
            };
            let keys: Vec<_> = (0..1 << w).filter(|&x| expected(x)).map(encode).collect();
            let mut sets = vec![
                Set::packed(d, &keys).unwrap(),
                Set::symbolic(d, rule, Order::Natural).unwrap(),
                Set::symbolic(d, rule, Order::Custom(&order)).unwrap(),
                Set::diagram(d, &keys, Order::Custom(&order)).unwrap(),
            ];
            if w % 2 == 0 {
                sets.push(Set::symbolic(d, rule, Order::Paired).unwrap());
            }
            for set in sets {
                assert_eq!(set.cardinality().try_usize(), Ok(keys.len()));
                for x in 0..1 << w {
                    assert_eq!(
                        set.contains_bytes(&encode(x)),
                        Ok(expected(x)),
                        "width {w}, rule {rule:?}, key {x}"
                    );
                }
            }
        }
    }
}

#[test]
fn wide_lists_match_ordered_byte_arrays() {
    for w in [256, 512, 1024] {
        let d = Domain::new(w).unwrap();
        let len = w / 8;
        let mut rows = vec![vec![0; len], vec![255; len]];
        let mut probes = Vec::new();
        // Index these bits from the low end, independently of the diagram map.
        for i in 0..w {
            let mut key = vec![0; len];
            key[len - 1 - i / 8] = 1 << (i % 8);
            rows.push(key.clone());
            if i < w / 2 {
                for j in [i, (i + 1) % (w / 2), (i + 2) % (w / 2)] {
                    let mut pair = key.clone();
                    pair[len / 2 - 1 - j / 8] = 1 << (j % 8);
                    if j == (i + 2) % (w / 2) {
                        probes.push(pair);
                    } else {
                        rows.push(pair);
                    }
                }
            }
        }
        for i in 1..len {
            let mut key = vec![0; len];
            key[i..].fill(255);
            let mut next = vec![0; len];
            next[i - 1] = 1;
            assert_eq!(d.address(&key).unwrap().successor_bytes().unwrap(), next);
            rows.push(key.clone());
            key[len - 1] -= 1;
            probes.push(key);
            next[len - 1] = 1;
            probes.push(next);
        }
        let oracle: BTreeSet<_> = rows.iter().cloned().collect();
        rows.reverse();
        rows.extend_from_within(..10);
        for set in [
            Set::packed(d, &rows).unwrap(),
            Set::diagram(d, &rows, Order::Paired).unwrap(),
        ] {
            assert_eq!(set.cardinality().try_usize(), Ok(oracle.len()));
            for key in rows.iter().chain(&probes) {
                assert_eq!(
                    set.contains_bytes(key),
                    Ok(oracle.contains(key)),
                    "width {w}, key {key:?}"
                );
            }
        }
    }
}

#[test]
fn invalid_inputs_are_rejected_in_all_profiles() {
    for width in [0, 1025, usize::MAX] {
        assert_eq!(Domain::new(width), Err(Error::InvalidWidth));
    }
    let d = Domain::new(3).unwrap();
    let other = Domain::new(4).unwrap();
    let foreign = other.address(&[0]).unwrap();
    for (bad, error) in [
        (&[][..], Error::WrongLength),
        (&[0, 0], Error::WrongLength),
        (&[8], Error::NonzeroPadding),
    ] {
        assert_eq!(Set::packed(d, &[&[0][..], bad]).err(), Some(error));
        assert_eq!(Set::diagram(d, &[bad], Order::Natural).err(), Some(error));
        for set in [
            Set::packed(d, &[[0]]).unwrap(),
            Set::symbolic(d, Rule::Full, Order::Natural).unwrap(),
        ] {
            assert_eq!(set.contains_bytes(bad), Err(error));
            assert_eq!(set.contains(foreign), Err(Error::WrongDomain));
        }
    }
    for order in [&[0, 1][..], &[0, 0, 2], &[2, 1, 3], &[0, 1, 2, 3]] {
        assert_eq!(
            Set::diagram(d, &[[0]], Order::Custom(order)).err(),
            Some(Error::InvalidOrder)
        );
    }
    assert_eq!(
        Set::symbolic(d, Rule::Bit(3), Order::Natural).err(),
        Some(Error::InvalidBit)
    );
    assert_eq!(
        Set::symbolic(d, Rule::EqualHalves, Order::Natural).err(),
        Some(Error::OddWidth)
    );
    assert_eq!(
        Set::diagram(d, &[[0]], Order::Paired).err(),
        Some(Error::OddWidth)
    );
    let wide = Domain::new(1024).unwrap();
    assert_eq!(
        Set::symbolic(wide, Rule::EqualHalves, Order::Natural).err(),
        Some(Error::UnsupportedOrder)
    );
}
