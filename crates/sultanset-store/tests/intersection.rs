use sultanset::{Domain, Error as KeyError, Order, Rule, Set};
use sultanset_store::{Error, Options, Store};

fn check(s: &mut Store, b: &Set, expected: u64) {
    assert_eq!(s.intersection_count(b).unwrap(), expected.into());
    assert_eq!(s.intersection_count_by_probe(b).unwrap(), expected.into());
    assert_eq!(
        s.to_packed(8192).unwrap().intersection_count(b).unwrap(),
        expected.into()
    );
}

#[test]
fn every_pair_of_three_bit_sets() {
    let dir = tempfile::tempdir().unwrap();
    let d = Domain::new(3).unwrap();
    let mut s = Store::create(dir.path().join("small"), d, Options::default()).unwrap();
    let sets: Vec<_> = (0..256)
        .map(|mask| {
            let keys: Vec<u64> = (0..8).filter(|k| mask & (1 << k) != 0).collect();
            Set::from_sorted_u64(d, &keys).unwrap()
        })
        .collect();
    for a in 0usize..256 {
        for k in 0..8 {
            s.assign(&[k], a & (1 << k) != 0).unwrap();
        }
        for (b, other) in sets.iter().enumerate() {
            let expected = u64::from((a & b).count_ones());
            assert_eq!(s.intersection_count(other).unwrap(), expected.into());
            assert_eq!(
                s.intersection_count_by_probe(other).unwrap(),
                expected.into()
            );
        }
        s.sync().unwrap();
    }
}

#[test]
fn clipped_blocks_gaps_pending_edits_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clipped");
    let d = Domain::with_len(17, 20481).unwrap();
    let mut s = Store::create(&path, d, Options::default()).unwrap();
    let key = |v: u32| v.to_be_bytes()[1..].to_vec();
    for v in (0..255)
        .chain(8192..8448)
        .chain(12288..16384)
        .chain([20480])
    {
        s.assign(&key(v), true).unwrap();
    }
    let resident = Set::from_u64(
        d,
        &[
            0, 254, 255, 4095, 4096, 8191, 8192, 8447, 8448, 12288, 16383, 16384, 20480,
        ],
    )
    .unwrap();
    check(&mut s, &resident, 7);
    assert_eq!(s.sync().unwrap(), 1);
    s.assign(&key(20480), false).unwrap();
    s.assign(&key(255), true).unwrap();
    s.assign(&key(4095), true).unwrap();
    assert!(matches!(
        s.to_packed(1),
        Err(Error::Key(KeyError::OutputLimit))
    ));
    check(&mut s, &resident, 8);
    assert_eq!(s.generation().unwrap(), 1);
    drop(s);
    let mut s = Store::open(path, Options::default()).unwrap();
    check(&mut s, &resident, 7);
}

#[test]
fn high_bits_maximum_and_same_stride_wrong_domains() {
    let dir = tempfile::tempdir().unwrap();
    for w in [1, 8, 9, 12, 13, 64, 257, 1024] {
        let d = Domain::new(w).unwrap();
        let mut s = Store::create(dir.path().join(w.to_string()), d, Options::default()).unwrap();
        let mut high = vec![255; d.byte_len()];
        high[0] >>= 8 * d.byte_len() - w;
        let low = vec![0; d.byte_len()];
        s.assign(&high, true).unwrap();
        let mut b = Set::packed(d, &[&high, &low]).unwrap();
        check(&mut s, &b, 1);
        b.remove(&high).unwrap();
        check(&mut s, &b, 0);
        let other_width = if w % 8 == 0 { w - 1 } else { w + 1 };
        for domain in [
            Domain::new(other_width).unwrap(),
            Domain::with_len(w, 1).unwrap(),
        ] {
            let bad = Set::from_u64(domain, &[]).unwrap();
            assert!(matches!(
                s.intersection_count(&bad),
                Err(Error::Key(KeyError::WrongDomain))
            ));
            assert!(matches!(
                s.intersection_count_by_probe(&bad),
                Err(Error::Key(KeyError::WrongDomain))
            ));
        }
        assert_eq!(s.sync().unwrap(), 1);
    }
}

#[test]
fn never_expand_an_inverted_or_symbolic_resident() {
    let dir = tempfile::tempdir().unwrap();
    let d = Domain::new(64).unwrap();
    let mut s = Store::create(dir.path().join("db"), d, Options::default()).unwrap();
    s.assign(&1u64.to_be_bytes(), true).unwrap();
    for b in [
        Set::from_u64(d, &[1]).unwrap().complement(),
        Set::rule(d, Rule::Bit(63)).unwrap(),
        Set::diagram(d, &[1u64.to_be_bytes()], Order::Natural).unwrap(),
    ] {
        assert!(matches!(
            s.intersection_count(&b),
            Err(Error::Key(KeyError::ExpectedPacked))
        ));
        assert!(matches!(
            s.intersection_count_by_probe(&b),
            Err(Error::Key(KeyError::ExpectedPacked))
        ));
    }
    assert_eq!(s.sync().unwrap(), 1);
}

#[cfg(feature = "metrics")]
#[test]
fn logical_reads_distinguish_cache_hits_misses_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let d = Domain::new(16).unwrap();
    let path = dir.path().join("metrics");
    let mut s = Store::create(&path, d, Options::default()).unwrap();
    for k in [0u16, 4096, 8192] {
        s.assign(&k.to_be_bytes(), true).unwrap();
    }
    s.sync().unwrap();
    drop(s);
    let mut s = Store::open(path, Options::default()).unwrap();
    let b = Set::from_u64(d, &[0, 1, 12288, 12289]).unwrap();
    assert_eq!(s.intersection_count_by_probe(&b).unwrap(), 1.into());
    assert_eq!((s.block_reads(), s.block_lookups()), (1, 2));
    let empty = Set::from_u64(d, &[]).unwrap();
    assert_eq!(s.intersection_count_by_probe(&empty).unwrap(), 0.into());
    assert_eq!(s.intersection_count(&empty).unwrap(), 0.into());
    assert_eq!((s.block_reads(), s.block_lookups()), (4, 2));
}
