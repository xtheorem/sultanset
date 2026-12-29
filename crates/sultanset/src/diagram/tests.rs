use super::*;
use crate::Set;
use biodivine_lib_bdd::BddValuation;

fn power(exponent: usize) -> Vec<u8> {
    let mut bytes = vec![0; exponent / 8 + 1];
    bytes[0] = 1 << (exponent % 8);
    bytes
}

#[test]
fn wide_symbolic_counts_and_membership() {
    for w in [256, 512, 1024] {
        let domain = Domain::new(w).unwrap();
        let natural = |rule| Set::symbolic(domain, rule, Order::Natural).unwrap();
        let mut with_zero = Diagram::rule(domain, Rule::OddParity, Order::Natural).unwrap();
        let zero = BddValuation::new(vec![false; w]);
        with_zero.bdd = with_zero.bdd.or(&zero.mk_bdd());
        let sets = [
            natural(Rule::Empty),
            natural(Rule::Full),
            natural(Rule::Bit(0)),
            natural(Rule::OddParity),
            Set::symbolic(domain, Rule::EqualHalves, Order::Paired).unwrap(),
            Set::from_diagram(domain, with_zero).unwrap(),
        ];
        let mut extra = power(w - 1);
        *extra.last_mut().unwrap() = 1;
        let counts = [
            vec![0],
            power(w),
            power(w - 1),
            power(w - 1),
            power(w / 2),
            extra,
        ];
        for (set, count) in sets.iter().zip(counts) {
            assert_eq!(set.cardinality().to_be_bytes(), count);
        }

        let check = |key: &[u8]| {
            let bits = key.iter().map(|b| b.count_ones()).sum::<u32>();
            let odd = bits % 2 == 1;
            let (a, b) = key.split_at(key.len() / 2);
            let expected = [false, true, key[0] >= 128, odd, a == b, odd || bits == 0];
            let address = domain.address(key).unwrap();
            for (set, answer) in sets.iter().zip(expected) {
                assert_eq!(set.contains(address), Ok(answer), "{w} bits, key {key:?}");
            }
        };
        let mut key = vec![0; w / 8];
        check(&key);
        check(&vec![255; w / 8]);
        let flip = |key: &mut [u8], i: usize| key[i / 8] ^= 1 << (i % 8);
        for i in 0..w {
            flip(&mut key, i);
            check(&key);
            for j in i + 1..w {
                flip(&mut key, j);
                check(&key);
                flip(&mut key, j);
            }
            flip(&mut key, i);
        }
        for (i, b) in key.iter_mut().enumerate() {
            *b = ((i % (w / 16)) * 37 + 11) as u8;
        }
        check(&key);
        for i in 0..w {
            flip(&mut key, i);
            check(&key);
            flip(&mut key, i);
        }
    }
}

fn probes(diagram: &Diagram, key: &[u8]) -> (bool, usize) {
    let mut visits = 0;
    let found = diagram.evaluate(|bit| {
        visits += 1;
        bit.read(key)
    });
    (found, visits)
}

#[test]
fn paired_equality_stops_at_first_mismatch() {
    for w in [16, 256, 512, 1024] {
        let domain = Domain::new(w).unwrap();
        let eq = Diagram::rule(domain, Rule::EqualHalves, Order::Paired).unwrap();
        // Keep paired levels and the graph fixed. Only change which pair is read first.
        let reverse: Vec<_> = (0..w / 2).rev().flat_map(|i| [i, i + w / 2]).collect();
        let back = Diagram::rule(domain, Rule::EqualHalves, Order::Custom(&reverse)).unwrap();
        assert_eq!(eq.bdd, back.bdd);
        assert_eq!(eq.bdd.size(), 3 * w / 2 + 2);
        let mut key = vec![0; w / 8];
        assert_eq!(probes(&eq, &key), (true, w));
        assert_eq!(probes(&back, &key), (true, w));
        for i in 0..w / 2 {
            key[i / 8] = 128 >> (i % 8);
            assert_eq!(probes(&eq, &key), (false, 2 * (i + 1)));
            assert_eq!(probes(&back, &key), (false, w - 2 * i));
            key[i / 8] = 0;
        }
        for (rule, expected) in [
            (Rule::Empty, 0),
            (Rule::Full, 0),
            (Rule::Bit(w - 1), 1),
            (Rule::OddParity, w),
        ] {
            let diagram = Diagram::rule(domain, rule, Order::Natural).unwrap();
            assert_eq!(probes(&diagram, &key).1, expected);
        }
        if w == 16 {
            let total: usize = (0..=u16::MAX)
                .map(|x| probes(&eq, &x.to_be_bytes()).1)
                .sum();
            assert_eq!(total, 4 * (65536 - 256));
        }
    }
}

fn paired_levels(w: usize) -> Vec<usize> {
    Order::Paired.levels(w).unwrap()
}

#[test]
fn combinations_choose_and_keep_the_expected_order() {
    let w = 40;
    let d = Domain::new(w).unwrap();
    let rule = |r, o| Diagram::rule(d, r, o).unwrap();
    let and = |a: &Diagram, b: &Diagram| {
        let x = Diagram::combine(d, (a, false), (b, false), Op::Intersection).unwrap();
        let y = Diagram::combine(d, (b, false), (a, false), Op::Intersection).unwrap();
        assert_eq!(x.levels(), y.levels());
        assert_eq!(x.bdd, y.bdd);
        x
    };
    let natural: Vec<_> = (0..w).collect();
    let paired = paired_levels(w);
    let custom: Vec<_> = (0..w).rev().collect();
    let c = Order::Custom(&custom);
    let bit = rule(Rule::Bit(3), Order::Natural);
    let equal = rule(Rule::EqualHalves, Order::Paired);
    let numeric = and(&bit, &rule(Rule::OddParity, Order::Natural));
    assert_eq!(numeric.levels(), natural);
    assert_eq!(and(&bit, &rule(Rule::Bit(4), c)).levels(), natural);
    assert_eq!(
        and(&bit, &rule(Rule::Bit(4), Order::Paired)).levels(),
        natural
    );
    // A constant has no preference of its own.
    let full = rule(Rule::Full, Order::Natural);
    assert_eq!(and(&full, &rule(Rule::Bit(4), c)).levels(), custom);
    let own = and(&rule(Rule::Bit(3), c), &rule(Rule::Bit(4), c));
    assert_eq!(own.levels(), custom);
    assert_eq!(and(&own, &bit).levels(), custom);
    // Equality keeps adjacent pairs, whether or not the other side is a rule.
    let pinned = and(&equal, &bit);
    assert_eq!(pinned.levels(), paired);
    // One of 3w/2 tests disappears. Two nodes are terminals.
    assert_eq!(pinned.bdd.size(), 3 * w / 2 + 1);
    assert_eq!(and(&equal, &numeric).levels(), paired);
    assert_eq!(and(&pinned, &own).levels(), paired);
}

#[test]
fn numeric_order_is_left_only_for_a_much_smaller_graph() {
    let w = 40;
    let d = Domain::new(w).unwrap();
    let fold = |pairs: &[(usize, usize)]| {
        let bit = |i| Diagram::rule(d, Rule::Bit(i), Order::Natural).unwrap();
        let mut all = Diagram::rule(d, Rule::Full, Order::Natural).unwrap();
        for &(i, j) in pairs {
            let same = Diagram::combine(d, (&bit(i), true), (&bit(j), false), Op::Xor).unwrap();
            all = Diagram::combine(d, (&all, false), (&same, false), Op::Intersection).unwrap();
        }
        all
    };
    // Two pairs of adjacent 10-bit fields exceed the first checkpoint, but
    // paired order would be worse.
    let fields: Vec<_> = (0..10).chain(20..30).map(|i| (i, i + 10)).collect();
    let fields = fold(&fields);
    assert!(fields.bdd.size() > 4096);
    assert_eq!(fields.levels(), Order::Natural.levels(w).unwrap());
    // Below the checkpoint equality of the halves is left in numeric order.
    let halves: Vec<_> = (0..w / 2).map(|i| (i, i + w / 2)).collect();
    let few = fold(&halves[..8]);
    assert_eq!(few.levels(), Order::Natural.levels(w).unwrap());
    let all = fold(&halves);
    assert_eq!(all.levels(), paired_levels(w));
    assert_eq!(all.bdd.size(), 3 * w / 2 + 2);
}

#[test]
fn conversion_matches_direct_construction_within_its_limit() {
    let w = 16;
    let d = Domain::new(w).unwrap();
    let mut mixed: Vec<_> = (0..w).collect();
    mixed.sort_by_key(|i| (i * 7) % w);
    let orders = [Order::Natural, Order::Paired, Order::Custom(&mixed)];
    for rule in [
        Rule::Empty,
        Rule::Full,
        Rule::Bit(5),
        Rule::OddParity,
        Rule::EqualHalves,
    ] {
        for from in orders {
            let source = Diagram::rule(d, rule, from).unwrap();
            for to in orders {
                let direct = Diagram::rule(d, rule, to).unwrap();
                let bdd = order::convert(&source, &direct.bits, MAX_PAIRS).unwrap();
                bdd.validate().unwrap();
                // Both graphs are reduced, so equal functions have equal
                // sizes. An empty difference proves the functions agree.
                assert_eq!(bdd.size(), direct.bdd.size());
                assert!(bdd.xor(&direct.bdd).is_false());
            }
        }
    }
    // Growth stops at the limit before a final graph can exist.
    let wide = Domain::new(1024).unwrap();
    let source = Diagram::rule(wide, Rule::EqualHalves, Order::Paired).unwrap();
    let numeric = Diagram::rule(wide, Rule::Full, Order::Natural).unwrap();
    for limit in [0, 1000, 4096, 65536] {
        let result = order::convert(&source, &numeric.bits, limit);
        assert_eq!(result.err(), Some(Error::Capacity));
    }
    // An already compatible order costs one step per node.
    let nodes = source.bdd.size() - 2;
    assert!(order::convert(&source, &source.bits, nodes).is_ok());
    assert!(order::convert(&source, &source.bits, nodes - 1).is_err());
}
