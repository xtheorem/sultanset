#![cfg(feature = "parallel")]
use sultanset::Domain;
use sultanset_store::{Error, Options, Store, parallel::with_prefix_workers};

#[test]
fn nested_pool_does_not_reenter_the_locked_writer() {
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Mutex::new(
        Store::create(
            dir.path().join("db"),
            Domain::new(16).unwrap(),
            Options::default(),
        )
        .unwrap(),
    );
    // Only one outer worker. Its queued sibling must never run while the
    // submitting task holds the lock. Use try_lock so a regression fails
    // immediately instead of hanging the test runner.
    let outer = rayon_core::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let keys: Vec<_> = (0..4096u16).rev().map(|i| (i << 4).to_be_bytes()).collect();
    let edits: Vec<_> = keys.iter().map(|key| (key.as_slice(), true)).collect();
    with_prefix_workers(4, |team| {
        outer.install(|| {
            rayon_core::join(
                || {
                    let mut db = store.lock().unwrap();
                    assert_eq!(db.assign_partitioned(team, &edits).unwrap(), 4096);
                },
                || assert!(store.try_lock().is_ok(), "writer re-entered"),
            );
        });
    })
    .unwrap();
    assert_eq!(
        store.into_inner().unwrap().cardinality().unwrap(),
        4096u64.into()
    );
}

#[test]
fn boundaries_and_pending_edits() {
    for workers in [0, 17] {
        assert!(with_prefix_workers(workers, |_| panic!("invalid pool")).is_err());
    }
    let tmp = tempfile::tempdir().unwrap();
    let opts = Options {
        cache_kib: 32,
        max_changes: 4,
    };
    let d = Domain::with_len(16, 60000u64).unwrap();
    for workers in [1, 2, 3, 4, 8, 16] {
        let path = tmp.path().join(workers.to_string());
        let mut store = Store::create(&path, d, opts).unwrap();
        with_prefix_workers(workers, |team| {
            let a = 1u16.to_be_bytes();
            let b = 50000u16.to_be_bytes();
            let c = 33000u16.to_be_bytes();
            let z = 60000u16.to_be_bytes();
            store.assign(&a, true).unwrap();
            assert_eq!(store.assign_partitioned(team, &[]).unwrap(), 0);
            assert!(matches!(
                store.assign_partitioned(team, &[(&a, false), (&b, true), (&z, true)]),
                Err(Error::Key(_))
            ));
            assert!(matches!(
                store.assign_partitioned(team, &[(&a[..], false); 5]),
                Err(Error::BatchTooLarge)
            ));
            assert_eq!(
                store
                    .assign_partitioned(team, &[(&b, true), (&a, false), (&b, false), (&c, true)])
                    .unwrap(),
                2
            );
            let edits = [(&b[..], true), (&c[..], false)];
            assert!(matches!(
                store.assign_partitioned(team, &edits),
                Err(Error::BatchFull)
            ));
            assert_eq!(store.to_packed(1).unwrap().select(0), Some(c.to_vec()));
            assert_eq!(
                store
                    .assign_partitioned(team, &[(&b, true), (&c, false), (&c, true)])
                    .unwrap(),
                1
            );
            assert_eq!(store.sync().unwrap(), 1);
            assert_eq!(store.assign_partitioned(team, &edits).unwrap(), 1);
            assert_eq!(store.generation().unwrap(), 1);
        })
        .unwrap();
        drop(store);
        let mut store = Store::open_checked(path, opts, 1).unwrap();
        assert_eq!(
            store.to_packed(2).unwrap().to_u64_vec(2).unwrap(),
            [33000, 50000]
        );
    }
}
