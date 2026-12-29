use sultanset::{Domain, Error, Order, Rule, Set};

type Binary = fn(&Set, &Set) -> Result<Set, Error>;
type Truth = fn(bool, bool) -> bool;
const OPS: [(Binary, Truth); 4] = [
    (Set::union, |a, b| a | b),
    (Set::intersection, |a, b| a & b),
    (Set::difference, |a, b| a & !b),
    (Set::symmetric_difference, |a, b| a ^ b),
];

// Require equality of each listed pair of logical bits, starting from
// single-bit rules in the supplied order.
fn equal_bits(d: Domain, order: Order<'_>, pairs: impl Iterator<Item = (usize, usize)>) -> Set {
    let bit = |i| Set::symbolic(d, Rule::Bit(i), order).unwrap();
    pairs.fold(Set::rule(d, Rule::Full).unwrap(), |acc, (i, j)| {
        let same = bit(i).symmetric_difference(&bit(j)).unwrap().complement();
        acc.intersection(&same).unwrap()
    })
}

fn count(set: &Set) -> u64 {
    set.cardinality().try_u64().unwrap()
}

fn same(a: &Set, b: &Set) {
    assert_eq!(a.cardinality(), b.cardinality());
    let diff = a.symmetric_difference(b).unwrap();
    assert_eq!(diff.cardinality(), &0.into());
}

// Four 10-bit fields A B C D in the low 40 bits. Alternating the address
// halves separates both equalities and needs about 2^20 nodes at width 40.
#[test]
fn field_equalities_in_a_forty_bit_domain() {
    for w in [40usize, 41, 42, 64, 1024] {
        let d = Domain::with_len(w, 1u64 << 40).unwrap();
        let fields = |x: usize, y: usize| {
            let base = w - 40;
            equal_bits(
                d,
                Order::Natural,
                (0..10).map(move |i| (base + x + i, base + y + i)),
            )
        };
        let ab = fields(0, 10);
        let cd = fields(20, 30);
        assert_eq!(count(&ab), 1 << 30, "{w}");
        assert_eq!(count(&cd), 1 << 30, "{w}");
        let both = ab.intersection(&cd).unwrap();
        assert_eq!(count(&both), 1 << 20, "{w}");
        same(&both, &cd.intersection(&ab).unwrap());
        assert_eq!(count(&ab.union(&cd).unwrap()), (1 << 31) - (1 << 20));
        assert_eq!(count(&ab.difference(&cd).unwrap()), (1 << 30) - (1 << 20));
        let member = |i: u64| (i >> 10) * 0x4010_0000 + (i & 1023) * 0x401;
        for i in [0, 1, 1023, 1024, 333_333, (1 << 20) - 1] {
            let x = member(i);
            let mut key = vec![0; w.div_ceil(8)];
            let n = key.len();
            key[n - 5..].copy_from_slice(&x.to_be_bytes()[3..]);
            assert_eq!(both.contains_bytes(&key), Ok(true));
            assert_eq!(both.select(i), Some(key.clone()), "{w} {i}");
            assert_eq!(both.rank(x), Ok(i.into()));
            for flip in 0..40 {
                key[n - 1 - flip / 8] ^= 1 << (flip % 8);
                assert_eq!(both.contains_bytes(&key), Ok(false));
                key[n - 1 - flip / 8] ^= 1 << (flip % 8);
            }
        }
    }
}

// SplitMix64
fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn check(set: &Set, truth: &[bool]) {
    let expected: Vec<_> = (0..truth.len() as u64)
        .filter(|&x| truth[x as usize])
        .collect();
    assert_eq!(count(set), expected.len() as u64);
    for (x, &answer) in truth.iter().enumerate() {
        assert_eq!(set.contains_bytes(&[x as u8]), Ok(answer));
    }
    assert_eq!(set.to_u64_vec(truth.len()).unwrap(), expected);
}

#[test]
fn random_formulas_in_unrelated_orders() {
    let mut seed = 0x0011;
    for round in 0..120 {
        let w = 5 + round % 4;
        let len = 1 + random(&mut seed) % (1 << w);
        let d = Domain::with_len(w, len).unwrap();
        let mut sets = Vec::new();
        for kind in 0..4 {
            let mut levels: Vec<_> = (0..w).collect();
            for i in (1..w).rev() {
                levels.swap(i, random(&mut seed) as usize % (i + 1));
            }
            let order = match kind {
                0 => Order::Natural,
                1 if w % 2 == 0 => Order::Paired,
                _ => Order::Custom(&levels),
            };
            let bit = |i| {
                let truth: Vec<_> = (0..len).map(|x| x >> (w - 1 - i) & 1 == 1).collect();
                (Set::symbolic(d, Rule::Bit(i), order).unwrap(), truth)
            };
            let (mut set, mut truth) = bit(0);
            for _ in 0..9 {
                let r = random(&mut seed) as usize;
                let (b, t) = bit(r % w);
                let (op, f) = OPS[(r >> 8) % 4];
                set = op(&set, &b).unwrap();
                truth.iter_mut().zip(t).for_each(|(x, y)| *x = f(*x, y));
                if r >> 16 & 1 == 1 {
                    set.invert();
                    truth.iter_mut().for_each(|x| *x = !*x);
                }
            }
            // Sparse edits must survive a change of order too.
            let x = random(&mut seed) % len;
            truth[x as usize] = set.toggle(&[x as u8]).unwrap();
            check(&set, &truth);
            sets.push((set, truth));
        }
        for (a, x) in &sets {
            for (b, y) in &sets {
                for (op, f) in OPS {
                    let truth: Vec<_> = x.iter().zip(y).map(|(&x, &y)| f(x, y)).collect();
                    check(&op(a, b).unwrap(), &truth);
                }
            }
        }
    }
}

#[test]
fn wide_equality_with_numeric_diagrams() {
    let power = |n: usize| {
        let mut bytes = vec![0; n / 8 + 1];
        bytes[0] = 1 << (n % 8);
        bytes
    };
    for w in [256usize, 512, 1024] {
        let h = w / 2;
        let d = Domain::new(w).unwrap();
        let equal = Set::rule(d, Rule::EqualHalves).unwrap();
        let reverse: Vec<_> = (0..h).rev().flat_map(|i| [i + h, i]).collect();
        let back = Set::symbolic(d, Rule::EqualHalves, Order::Custom(&reverse)).unwrap();
        same(&equal, &back);
        // Bits 0 and 9 agree, therefore so do their copies.
        let few = equal_bits(d, Order::Natural, [(0, h + 9)].into_iter());
        // The low 4k bits hold two equal pairs of k-bit fields.
        let fields = |k: usize| {
            let pairs = (0..k).chain(2 * k..3 * k);
            equal_bits(
                d,
                Order::Natural,
                pairs.map(|i| (w - 4 * k + i, w - 3 * k + i)),
            )
        };
        // Reversing a graph takes many more steps than interleaving it.
        for (eq, k) in [(&equal, 10), (&back, 6)] {
            for (other, removed) in [(&few, 1), (&fields(k), 2 * k)] {
                let x = eq.intersection(other).unwrap();
                assert_eq!(x.cardinality().to_be_bytes(), power(h - removed));
                same(&x, &other.intersection(eq).unwrap());
                // Both operands are now general graphs in different orders.
                same(&x, &x.intersection(other).unwrap());
                let rest = other.difference(&x).unwrap();
                assert_eq!(rest.intersection_count(eq).unwrap(), 0.into());
                same(other, &rest.union(&x).unwrap());
            }
        }
    }
}

// Ordinary bit rules can describe equal halves without saying so. Numeric
// order needs 3 * 2^(w/2) nodes for the finished set.
#[test]
fn equal_halves_written_with_bit_rules() {
    for w in [24usize, 32, 40, 64, 256, 1024] {
        let h = w / 2;
        let d = Domain::new(w).unwrap();
        let rule = Set::rule(d, Rule::EqualHalves).unwrap();
        let up = equal_bits(d, Order::Natural, (0..h).map(|i| (i, i + h)));
        same(&up, &rule);
        let down = equal_bits(d, Order::Natural, (0..h).rev().map(|i| (i, i + h)));
        same(&down, &up);
    }
    // Both parts are small in numeric order. Only their intersection is not.
    let d = Domain::new(40).unwrap();
    let part = |r: std::ops::Range<usize>| equal_bits(d, Order::Natural, r.map(|i| (i, i + 20)));
    let whole = part(0..10).intersection(&part(10..20)).unwrap();
    same(&whole, &Set::rule(d, Rule::EqualHalves).unwrap());
}

// a=c and b=d together with a=d and b=c needs about 2^512 nodes unless
// the four corresponding bits are adjacent. Losing a supplied order at any
// step below would exceed the limits.
fn crossed(k: usize) -> (Domain, Vec<usize>, Set, Set) {
    let d = Domain::new(4 * k).unwrap();
    let joint: Vec<_> = (0..k)
        .flat_map(|i| [i, i + 2 * k, i + k, i + 3 * k])
        .collect();
    let order = Order::Custom(&joint);
    let straight = Set::symbolic(d, Rule::EqualHalves, order).unwrap();
    let cross = equal_bits(
        d,
        order,
        (0..k).flat_map(|i| [(i, i + 3 * k), (i + k, i + 2 * k)]),
    );
    (d, joint, straight, cross)
}

#[test]
fn shared_custom_order_is_kept() {
    let (d, _, straight, cross) = crossed(64);
    let both = straight.intersection(&cross).unwrap();
    assert_eq!(
        both.cardinality().to_be_bytes(),
        [1, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    same(&both, &cross.intersection(&straight).unwrap());
    // Rules in another order adopt the order of the existing graph.
    let odd = Set::rule(d, Rule::OddParity).unwrap();
    let equal = Set::rule(d, Rule::EqualHalves).unwrap();
    assert_eq!(both.intersection_count(&odd).unwrap(), 0.into());
    same(&both, &cross.intersection(&equal).unwrap());
    let top = Set::rule(d, Rule::Bit(0)).unwrap();
    let half = both.intersection(&top).unwrap();
    assert_eq!(count(&half), 1 << 63);
}

#[test]
fn incompatible_orders_reach_a_limit_without_changing_operands() {
    // Numeric order is exponential for equal halves. Paired order is
    // exponential for the two field equalities. Neither fits at 40 bits.
    let d = Domain::new(40).unwrap();
    let pairs = || (0..10).chain(20..30).map(|i| (i, i + 10));
    let equal = Set::rule(d, Rule::EqualHalves).unwrap();
    let fields = equal_bits(d, Order::Natural, pairs());
    assert_eq!(equal.intersection(&fields).err(), Some(Error::Capacity));
    assert_eq!(fields.union(&equal).err(), Some(Error::Capacity));
    assert_eq!(count(&equal), 1 << 20);
    assert_eq!(count(&fields), 1 << 20);
    // An order chosen for both relations keeps all three sets small.
    let joint: Vec<_> = (0..10).flat_map(|i| [i, i + 20, i + 10, i + 30]).collect();
    let fields = equal_bits(d, Order::Custom(&joint), pairs());
    let all = equal.intersection(&fields).unwrap();
    assert_eq!(count(&all), 1 << 10);
    assert_eq!(all.select(1).unwrap(), 0x4010_0401u64.to_be_bytes()[3..]);
}

#[cfg(feature = "snapshots")]
mod snapshots {
    use super::*;
    use sultanset::snapshot::{Limits, decode, encode};

    #[test]
    fn restored_diagrams_keep_a_useful_order() {
        let limits = Limits::default();
        let (d, joint, straight, cross) = crossed(64);
        let copies = [&straight, &cross].map(|s| {
            let bytes = encode(s, limits).unwrap();
            let copy = decode(&bytes, limits).unwrap();
            assert_eq!(encode(&copy, limits).unwrap(), bytes);
            copy
        });
        let both = copies[0].intersection(&copies[1]).unwrap();
        assert_eq!(both.cardinality().try_u64(), Err(Error::CountOverflow));
        same(&copies[1], &cross);
        same(&both, &straight.intersection(&cross).unwrap());
        // Restored rules have to supply the order for new diagrams.
        let bit = |i| {
            let s = Set::symbolic(d, Rule::Bit(i), Order::Custom(&joint)).unwrap();
            decode(&encode(&s, limits).unwrap(), limits).unwrap()
        };
        let k = d.width() / 4;
        let mut again = Set::rule(d, Rule::Full).unwrap();
        for (i, j) in (0..k).flat_map(|i| [(i, i + 3 * k), (i + k, i + 2 * k)]) {
            let pair = bit(i).symmetric_difference(&bit(j)).unwrap().complement();
            again = again.intersection(&pair).unwrap();
        }
        same(&again, &cross);
    }

    #[test]
    fn numeric_paired_and_edited_diagrams_round_trip() {
        let limits = Limits::default();
        for w in [40usize, 41, 42, 64, 1024] {
            let d = Domain::with_len(w, 1u64 << 40).unwrap();
            let base = w - 40;
            let pairs = (0..10).chain(20..30).map(|i| (base + i, base + i + 10));
            let mut s = equal_bits(d, Order::Natural, pairs);
            s.assign_u64(1, true).unwrap();
            s.assign_u64(0, false).unwrap();
            for s in [s.complement(), s] {
                let bytes = encode(&s, limits).unwrap();
                let copy = decode(&bytes, limits).unwrap();
                assert_eq!(encode(&copy, limits).unwrap(), bytes);
                assert_eq!(copy.select(5), s.select(5));
                same(&copy, &s);
            }
            if w % 2 == 0 {
                let s = Set::rule(d, Rule::EqualHalves)
                    .unwrap()
                    .difference(&Set::rule(d, Rule::Bit(w - 1)).unwrap())
                    .unwrap();
                let bytes = encode(&s, limits).unwrap();
                let copy = decode(&bytes, limits).unwrap();
                assert_eq!(encode(&copy, limits).unwrap(), bytes);
                same(&copy, &s);
            }
        }
    }
}
