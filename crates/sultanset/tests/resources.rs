use sultanset::{Domain, Error, Order, Rule, Set};

// Natural order reads x1 and x2 before y. The intersection must remember
// many distinct pairs of partial states even though the result is small.
fn equals_field(k: usize, offset: usize) -> Set {
    let d = Domain::new((3 * k) | 1).unwrap();
    let bit = |i| Set::rule(d, Rule::Bit(i)).unwrap();
    (0..k).fold(Set::rule(d, Rule::Full).unwrap(), |acc, i| {
        let equal = bit(offset + i)
            .symmetric_difference(&bit(2 * k + i))
            .unwrap()
            .complement();
        acc.intersection(&equal).unwrap()
    })
}

#[test]
fn reachable_pair_limit_is_distinct_from_result_size() {
    let small = equals_field(5, 0)
        .intersection(&equals_field(5, 5))
        .unwrap();
    assert_eq!(small.cardinality(), &32.into());
    let left = equals_field(11, 0);
    let right = equals_field(11, 11);
    assert!(matches!(left.intersection(&right), Err(Error::Capacity)));
    // The product bound also overflows the budget on identical operands,
    // but only matching pairs are reached.
    assert_eq!(left.intersection_count(&left).unwrap(), *left.cardinality());
}

// Unique first and last 16 bits force 992 private levels per key.
fn keys(n: u16) -> Vec<[u8; 128]> {
    (0..n)
        .map(|i| {
            let mut key = [0; 128];
            key[..2].copy_from_slice(&i.to_be_bytes());
            key[126..].copy_from_slice(&i.to_be_bytes());
            key
        })
        .collect()
}

#[test]
fn oversized_list_rejects_without_limiting_packed_keys() {
    let d = Domain::new(1024).unwrap();
    let keys = keys(1024);
    assert!(matches!(
        Set::diagram(d, &keys, Order::Natural),
        Err(Error::Capacity)
    ));
    assert_eq!(Set::packed(d, &keys).unwrap().cardinality(), &1024.into());
}

#[test]
fn numeric_traversal_handles_skipped_bits_edits_and_complements() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Set>();
    let d = Domain::new(1024).unwrap();
    let keys = keys(512);
    let mut s = Set::diagram(d, &keys, Order::Natural).unwrap();
    let mut p = Set::packed(d, &keys).unwrap();
    let mask = Set::rule(d, Rule::Bit(1023)).unwrap();
    for set in [&mut s, &mut p] {
        set.remove(&keys[300]).unwrap();
        set.assign_u64(1, true).unwrap();
    }
    assert!(s.members(d.all()).unwrap().eq(p.members(d.all()).unwrap()));
    assert_eq!(
        s.filter_by(&mask).unwrap().counts(),
        p.filter_by(&mask).unwrap().counts()
    );
    assert!(
        s.to_packed(512)
            .unwrap()
            .packed_keys()
            .unwrap()
            .eq(p.packed_keys().unwrap())
    );
    assert!(
        s.complement()
            .runs(d.all())
            .unwrap()
            .eq(p.complement().runs(d.all()).unwrap())
    );
    let skip = Set::rule(d, Rule::Bit(1023)).unwrap();
    assert_eq!(skip.collect_members(1..6, 3).unwrap().len(), 3);
}
