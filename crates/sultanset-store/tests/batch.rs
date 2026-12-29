use sultanset::Domain;
use sultanset_store::{Error, Options, Store};

#[test]
fn exhaustive_small_batches() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::create(
        dir.path().join("db"),
        Domain::new(2).unwrap(),
        Options::default(),
    )
    .unwrap();
    let keys = [[0], [1], [2], [3]];
    for start in 0..16u8 {
        // Each digit encodes a key and a boolean. Include repeated keys.
        for len in 0..=3 {
            for mut code in 0..8usize.pow(len) {
                for (i, k) in keys.iter().enumerate() {
                    s.assign(k, start & (1 << i) != 0).unwrap();
                }
                let mut expected = start;
                let mut edits = vec![];
                for _ in 0..len {
                    let i = code % 4;
                    let value = code & 4 != 0;
                    code /= 8;
                    if value {
                        expected |= 1 << i;
                    } else {
                        expected &= !(1 << i);
                    }
                    edits.push((keys[i].as_slice(), value));
                }
                assert_eq!(
                    s.assign_batch(&edits).unwrap(),
                    (expected ^ start).count_ones() as usize
                );
                assert_eq!(
                    s.cardinality().unwrap(),
                    u64::from(expected.count_ones()).into()
                );
                for (i, k) in keys.iter().enumerate() {
                    assert_eq!(s.contains_bytes(k).unwrap(), expected & (1 << i) != 0);
                }
            }
        }
    }
    assert_eq!(s.generation().unwrap(), 0);
}

#[test]
fn validation_and_capacity_are_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let opts = Options {
        max_changes: 4,
        cache_kib: 32,
    };
    let d = Domain::with_len(15, 20000u64).unwrap();
    let mut s = Store::create(&path, d, opts).unwrap();
    let k = |n: u16| n.to_be_bytes();
    assert_eq!(s.assign_batch(&[(&k(0), true), (&k(0), false)]).unwrap(), 0);
    assert_eq!(s.sync().unwrap(), 0);
    for n in [1, 5000, 10000] {
        s.assign(&k(n), true).unwrap();
    }
    for invalid in [&k(20000)[..], &[0xff, 0], &[0]] {
        assert!(matches!(
            s.assign_batch(&[(&k(1), false), (&k(5000), false), (invalid, true)]),
            Err(Error::Key(_))
        ));
    }
    assert!(matches!(
        s.assign_batch(&[(&[0, 1][..], false); 5]),
        Err(Error::BatchTooLarge)
    ));
    let a = k(1);
    let b = k(15000);
    let retry = [(b.as_slice(), true), (a.as_slice(), false)];
    assert!(matches!(s.assign_batch(&retry), Err(Error::BatchFull)));
    assert_eq!(
        s.to_packed(3).unwrap().to_u64_vec(3).unwrap(),
        [1, 5000, 10000]
    );
    // Three submitted assignments but just one net change.
    assert_eq!(
        s.assign_batch(&[(&a, false), (&b, true), (&a, true)])
            .unwrap(),
        1
    );
    assert_eq!(s.assign_batch(&[(&a, true), (&b, true)]).unwrap(), 0);
    assert!(matches!(s.assign_batch(&retry), Err(Error::BatchFull)));
    assert_eq!(s.sync().unwrap(), 1);
    assert_eq!(s.assign_batch(&retry).unwrap(), 1);
    assert_eq!(s.sync().unwrap(), 2);
    drop(s);
    let mut db = Store::open_checked(path, opts, 2).unwrap();
    assert_eq!(
        db.to_packed(3).unwrap().to_u64_vec(3).unwrap(),
        [5000, 10000, 15000]
    );
}

#[test]
fn wide_shuffled_duplicates_and_block_transitions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut s = Store::create(&path, Domain::new(1024).unwrap(), Options::default()).unwrap();
    let mut keys = vec![];
    for i in (0..300u16).rev() {
        for high in [255, 0, 128] {
            let mut k = [255; 128];
            k[0] = high;
            k[126..].copy_from_slice(&i.to_be_bytes());
            keys.push(k);
        }
    }
    let mut edits: Vec<_> = keys.iter().map(|k| (k.as_slice(), true)).collect();
    edits.extend(keys.iter().step_by(3).map(|k| (k.as_slice(), false)));
    edits.push((&[255; 128], true));
    assert_eq!(s.assign_batch(&edits).unwrap(), 601);
    assert_eq!(s.sync().unwrap(), 1);
    #[cfg(feature = "metrics")]
    assert_eq!(s.block_flushes(), 3);
    let mut expected: Vec<_> = keys.iter().filter(|k| k[0] != 255).copied().collect();
    expected.push([255; 128]);
    expected.sort();
    let removals: Vec<_> = expected[..500]
        .iter()
        .rev()
        .map(|k| (k.as_slice(), false))
        .collect();
    assert_eq!(s.assign_batch(&removals).unwrap(), 500);
    let mut view = vec![];
    s.scan(|k| view.push(k.to_vec())).unwrap();
    assert_eq!(view, expected[500..]);
    drop(s);
    let mut db = Store::open_checked(path, Options::default(), 1).unwrap();
    let mut got = vec![];
    db.scan(|k| got.push(k.to_vec())).unwrap();
    assert_eq!(got, expected);
}
