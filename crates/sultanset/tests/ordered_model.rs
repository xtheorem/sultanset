//! Compose two already combined sets, then compare with an integer oracle.
//! Every five-bit level permutation is used once on each side per length.
use sultanset::{Domain, Order, Rule, Set};

fn permutations(bits: &mut [usize; 5], i: usize, out: &mut Vec<[usize; 5]>) {
    if i == bits.len() {
        out.push(*bits);
        return;
    }
    for j in i..bits.len() {
        bits.swap(i, j);
        permutations(bits, i + 1, out);
        bits.swap(i, j);
    }
}

fn check(s: &Set, len: u8, expected: impl Fn(u8) -> bool) {
    let keys: Vec<u8> = (0..len).filter(|&x| expected(x)).collect();
    assert_eq!(s.cardinality().try_usize(), Ok(keys.len()));
    let all = s.domain().all();
    let actual = s.collect_members(all, keys.len()).unwrap();
    assert!(actual.iter().map(|k| k[0]).eq(keys.iter().copied()));
    for x in 0..=len {
        let i = keys.partition_point(|&v| v < x);
        assert_eq!(s.rank(u64::from(x)).unwrap().try_usize(), Ok(i));
        assert_eq!(
            s.select(u64::from(x)),
            keys.get(usize::from(x)).map(|&v| vec![v])
        );
        if x < len {
            assert_eq!(s.contains_bytes(&[x]), Ok(expected(x)));
        }
    }
}

#[test]
fn changed_order_clipping_edits_and_round_trip() {
    let mut orders = Vec::new();
    permutations(&mut [0, 1, 2, 3, 4], 0, &mut orders);
    assert_eq!(orders.len(), 120);
    for len in [0u8, 9, 29, 32] {
        let d = Domain::with_len(5, u64::from(len)).unwrap();
        for (i, a) in orders.iter().enumerate() {
            let b = &orders[(37 * i + 11) % orders.len()];
            let rule = |r, order| Set::symbolic(d, r, Order::Custom(order)).unwrap();
            let mut left = rule(Rule::OddParity, a)
                .difference(&rule(Rule::Bit(1), a))
                .unwrap();
            let mut right = rule(Rule::Bit(3), b)
                .symmetric_difference(&rule(Rule::Bit(0), b))
                .unwrap();
            if len > 0 {
                left.toggle(&[len - 1]).unwrap();
                right.toggle(&[0]).unwrap();
            }
            left.invert();
            let intersection = left.intersection(&right).unwrap();
            let answer = intersection
                .symmetric_difference(&rule(Rule::Bit(4), b))
                .unwrap();
            let oracle = |x: u8| {
                let l = !(((x.count_ones() % 2 == 1) && (x & 8 == 0)) ^ (x + 1 == len));
                let r = (x & 2 != 0) ^ (x & 16 != 0) ^ (x == 0);
                (l && r) ^ (x & 1 != 0)
            };
            check(&answer, len, oracle);
            #[cfg(feature = "snapshots")]
            {
                use sultanset::snapshot::{Limits, decode, encode};
                let data = encode(&answer, Limits::default()).unwrap();
                let restored = decode(&data, Limits::default()).unwrap();
                check(&restored, len, oracle);
                let twice = restored.difference(&right).unwrap();
                check(&twice, len, |x| {
                    oracle(x) && !((x & 2 != 0) ^ (x & 16 != 0) ^ (x == 0))
                });
            }
        }
    }
}
