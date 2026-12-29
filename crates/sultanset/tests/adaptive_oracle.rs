//! Black-box comparisons. Build expected results with integer masks and
//! sorted byte strings, without calling production projection helpers.
use sultanset::{
    Domain, Error, Rule, Set,
    adaptive::{AdaptiveSet, Layout, Options},
};

fn bytes(value: u64, width: usize) -> Vec<u8> {
    let mut buf = vec![0; width.div_ceil(8)];
    let n = buf.len().min(8);
    let start = buf.len() - n;
    buf[start..].copy_from_slice(&value.to_be_bytes()[8 - n..]);
    buf
}

fn values(mask: usize, len: usize) -> Vec<u64> {
    (0..len)
        .filter(|x| (mask >> x) & 1 == 1)
        .map(|x| x as u64)
        .collect()
}

fn import(d: Domain, keys: &[Vec<u8>], force: Option<Layout>) -> AdaptiveSet {
    AdaptiveSet::from_sorted_bytes(
        d,
        keys.concat(),
        Options {
            force,
            ..Options::default()
        },
    )
    .unwrap()
}

#[test]
fn every_clipped_pair() {
    let mut pairs = 0;
    for len in 0..=8 {
        // Wide storage even for tiny logical domains exposes narrowing mistakes.
        let d = Domain::with_len(17, len as u64).unwrap();
        let mut operands = vec![];
        for mask in 0..1usize << len {
            let xs = values(mask, len);
            let keys: Vec<_> = xs.iter().map(|&x| bytes(x, 17)).collect();
            let a = import(d, &keys, None);
            assert_eq!(a.domain(), d);
            assert_eq!(a.cardinality().try_usize().unwrap(), keys.len());
            assert!(a.iter().eq(keys.clone()));
            for i in 0..len {
                assert_eq!(
                    a.contains_bytes(&bytes(i as u64, 17)).unwrap(),
                    mask & (1 << i) != 0
                );
            }
            assert_eq!(
                a.contains_bytes(&bytes(len as u64, 17)),
                Err(Error::OutOfDomain)
            );
            let b = Set::from_u64(d, &xs).unwrap();
            for end in 0..=len as u64 {
                let expected = xs.partition_point(|&x| x < end);
                assert_eq!(a.rank(end).unwrap().try_usize().unwrap(), expected);
                assert!(
                    a.members(end..len as u64)
                        .unwrap()
                        .eq(keys[expected..].iter().cloned())
                );
            }
            for i in 0..=keys.len() {
                assert_eq!(a.select(i as u64), keys.get(i).cloned());
            }
            assert_eq!(a.rank(len as u64 + 1), Err(Error::InvalidWindow));
            let restored = a.to_packed(keys.len()).unwrap();
            assert!(restored.complement().to_u64_vec(len).unwrap() == values(!mask, len));
            operands.push((a, b));
        }
        for (i, (a, _)) in operands.iter().enumerate() {
            for (j, (other, b)) in operands.iter().enumerate() {
                let expected = (i & j).count_ones() as u64;
                assert_eq!(a.intersection_count(b).unwrap(), expected.into());
                assert_eq!(a.overlap(other).unwrap(), expected.into());
                assert_eq!(a.overlap(other).unwrap() == 0.into(), i & j == 0);
                pairs += 1;
            }
        }
    }
    assert_eq!(pairs, 87_381);
}

#[test]
fn structured_and_scattered_at_every_width() {
    for width in 1usize..=1024 {
        let d = Domain::new(width).unwrap();
        let mut top = vec![255; d.byte_len()];
        top[0] >>= d.byte_len() * 8 - width;
        let mut keys = vec![top.clone(), vec![0; d.byte_len()]];
        for bit in [0, width / 2, width - 1] {
            let mut key = top.clone();
            key[d.byte_len() - 1 - bit / 8] ^= 1 << (bit % 8);
            keys.push(key);
        }
        keys.sort();
        keys.dedup();
        let probe = Set::rule(d, Rule::Bit(width - 1)).unwrap();
        for force in [
            None,
            Some(Layout::Packed),
            Some(Layout::Projected),
            Some(Layout::MaskedList),
        ] {
            let a = import(d, &keys, force);
            assert!(a.iter().eq(keys.clone()), "width {width}");
            assert!(a.members(d.all()).unwrap().eq(keys.clone()));
            assert!(a.members(d.length()..d.length()).unwrap().next().is_none());
            assert_eq!(a.rank(d.length()).as_ref(), Ok(a.cardinality()));
            assert_eq!(a.select(d.length()), None);
            for x in &keys {
                assert!(a.contains_bytes(x).unwrap());
            }
            let odds = keys.iter().filter(|x| x.last().unwrap() & 1 == 1).count();
            assert_eq!(
                a.intersection_count(&probe).unwrap().try_usize().unwrap(),
                odds
            );
        }
    }
}

#[test]
fn projected_membership_includes_fixed_bits() {
    for (width, shift) in [(64, 40), (65, 7), (127, 63), (256, 0), (1024, 0)] {
        let d = Domain::new(width).unwrap();
        let keys: Vec<Vec<u8>> = (0u64..512)
            .map(|i| {
                let mut key = bytes(0, width);
                for bit in 0..9 {
                    let pos = shift + bit;
                    key[d.byte_len() - 1 - pos / 8] |= (((i >> bit) & 1) as u8) << (pos % 8);
                }
                key
            })
            .collect();
        let a = import(d, &keys, None);
        assert!(a.retained_bytes() < keys.len() * d.byte_len());
        assert!(a.iter().eq(keys.clone()));
        for key in keys.iter().step_by(17) {
            for bit in 0..width {
                let mut x = key.clone();
                x[d.byte_len() - 1 - bit / 8] ^= 1 << (bit % 8);
                assert_eq!(
                    a.contains_bytes(&x).unwrap(),
                    keys.binary_search(&x).is_ok()
                );
            }
        }
    }
}

#[test]
fn invalid_last_key_and_domain_mismatch() {
    let d = Domain::with_len(9, 400).unwrap();
    for (tail, error) in [
        (vec![1], Error::WrongLength),
        (vec![1, 0], Error::UnsortedKeys),
        (vec![0, 250], Error::UnsortedKeys),
        (vec![2, 0], Error::NonzeroPadding),
        (vec![1, 144], Error::OutOfDomain),
    ] {
        let mut body = (0..=256u16).flat_map(u16::to_be_bytes).collect::<Vec<_>>();
        body.extend(tail);
        assert_eq!(
            AdaptiveSet::from_sorted_bytes(d, body, Options::default()).err(),
            Some(error)
        );
    }
    let a = import(d, &[bytes(1, 9)], None);
    for other in [Domain::new(9).unwrap(), Domain::with_len(10, 400).unwrap()] {
        let b = Set::from_u64(other, &[1]).unwrap();
        assert_eq!(a.intersection_count(&b), Err(Error::WrongDomain));
    }
}
