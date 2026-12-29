use std::collections::BTreeSet;
use sultanset::Domain;
use sultanset_store::{Error, Options, Store};

fn options() -> Options {
    Options {
        cache_kib: 32,
        max_changes: 10000,
    }
}

#[test]
fn zero_change_budget_is_rejected_before_reserving_a_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let d = Domain::new(8).unwrap();
    let zero = Options {
        max_changes: 0,
        ..options()
    };
    for result in [Store::create(&path, d, zero), Store::open(&path, zero)] {
        assert!(
            matches!(result, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput)
        );
    }
    assert!(!path.exists());
    drop(Store::create(&path, d, options()).unwrap());
    assert!(
        matches!(Store::open_checked(&path, zero, 0), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput)
    );
}

fn check(s: &mut Store, reference: &BTreeSet<Vec<u8>>) {
    let mut found = vec![];
    s.scan(|k| found.push(k.to_vec())).unwrap();
    assert!(found.iter().eq(reference.iter()));
    assert_eq!(s.cardinality().unwrap(), (found.len() as u64).into());
    let packed = s.to_packed(reference.len()).unwrap();
    assert_eq!(packed.domain(), s.domain());
    assert!(
        packed
            .members(s.domain().all())
            .unwrap()
            .eq(reference.iter().cloned())
    );
}

#[test]
fn export_across_block_encodings_and_clipped_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let d = Domain::with_len(17, 8200).unwrap();
    let mut s = Store::create(&path, d, options()).unwrap();
    let values: Vec<_> = (0u64..255).chain(4096..4352).chain([8199]).collect();
    for v in values.iter().rev() {
        s.assign(&v.to_be_bytes()[5..], true).unwrap();
    }
    let n = values.len();
    assert!(matches!(
        s.to_packed(n - 1),
        Err(Error::Key(sultanset::Error::OutputLimit))
    ));
    let copy = s.to_packed(n).unwrap();
    assert_eq!(copy.domain(), d);
    assert_eq!(s.generation().unwrap(), 0);
    s.assign(&[0, 0, 0], false).unwrap();
    assert_eq!(s.to_packed(n).unwrap().to_u64_vec(n).unwrap(), values[1..]);
    assert_eq!(copy.to_u64_vec(n).unwrap(), values);
    drop(s);
    let mut reopened = Store::open(path, options()).unwrap();
    assert_eq!(reopened.to_packed(0).unwrap().cardinality(), &0.into());
}

#[test]
fn domains_counts_and_reopen() {
    let temp = tempfile::tempdir().unwrap();
    for w in [1, 7, 8, 9, 12, 13, 16, 64, 255, 256, 512, 1023, 1024] {
        let path = temp.path().join(w.to_string());
        let d = Domain::new(w).unwrap();
        let mut s = Store::create(&path, d, options()).unwrap();
        assert!(Store::open(&path, options()).is_err());
        assert!(Store::create(&path, d, options()).is_err());
        let mut expected = BTreeSet::new();
        let mut max = vec![255; d.byte_len()];
        max[0] >>= 8 * d.byte_len() - w;
        let mut keys = vec![max, vec![0; d.byte_len()]];
        for i in 0..w {
            let mut k = vec![0; d.byte_len()];
            k[d.byte_len() - 1 - i / 8] = 1 << (i % 8);
            keys.push(k);
        }
        for k in &keys {
            assert_eq!(s.assign(k, true).unwrap(), expected.insert(k.clone()));
        }
        assert!(s.assign(&[], true).is_err());
        if w % 8 != 0 {
            assert!(s.assign(&vec![255; d.byte_len()], true).is_err());
        }
        check(&mut s, &expected);
        assert_eq!(s.sync().unwrap(), 1);
        drop(s);
        let mut s = Store::open(&path, options()).unwrap();
        assert_eq!(s.domain(), d);
        for k in keys.iter().rev().step_by(3) {
            assert_eq!(s.assign(k, false).unwrap(), expected.remove(k));
        }
        check(&mut s, &expected);
        s.sync().unwrap();
        drop(s);
        check(&mut Store::open(path, options()).unwrap(), &expected);
    }
}

#[test]
fn clipping_backpressure_and_abandonment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let opts = Options {
        max_changes: 2,
        ..options()
    };
    let d = Domain::with_len(13, 5000u64).unwrap();
    assert!(Store::open(&path, opts).is_err());
    let mut s = Store::create(&path, d, opts).unwrap();
    assert_eq!(s.sync().unwrap(), 0);
    assert!(s.assign(&5000u16.to_be_bytes(), true).is_err());
    assert!(s.assign(&[0, 0], true).unwrap());
    assert!(s.assign(&4999u16.to_be_bytes(), true).unwrap());
    assert!(!s.assign(&[0, 0], true).unwrap());
    assert!(matches!(s.assign(&[0, 1], true), Err(Error::BatchFull)));
    assert!(!s.contains_bytes(&[0, 1]).unwrap());
    assert_eq!(s.sync().unwrap(), 1);
    assert_eq!(s.sync().unwrap(), 1);
    s.assign(&[0, 1], true).unwrap();
    s.assign(&4999u16.to_be_bytes(), false).unwrap();
    s.scan(|_| {}).unwrap();
    drop(s);
    let mut s = Store::open(&path, opts).unwrap();
    assert_eq!(s.domain(), d);
    check(
        &mut s,
        &BTreeSet::from([vec![0, 0], 4999u16.to_be_bytes().to_vec()]),
    );
    let mut empty = Store::create(
        dir.path().join("empty"),
        Domain::with_len(5, 0u64).unwrap(),
        opts,
    )
    .unwrap();
    assert!(empty.contains_bytes(&[0]).is_err());
    check(&mut empty, &BTreeSet::new());
}

#[test]
fn sparse_dense_transitions_with_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut s = Store::create(&path, Domain::with_len(16, 8193u64).unwrap(), options()).unwrap();
    let mut reference = BTreeSet::new();
    for n in [255u16, 256, 4096, 256, 255, 1, 0] {
        for i in (0..4096u16).rev() {
            let k = (4096 + i).to_be_bytes();
            let changed = if i < n {
                reference.insert(k.to_vec())
            } else {
                reference.remove(k.as_slice())
            };
            assert_eq!(s.assign(&k, i < n).unwrap(), changed);
        }
        assert!(!s.contains_bytes(&[0, 0]).unwrap());
        check(&mut s, &reference);
        s.sync().unwrap();
        drop(s);
        s = Store::open(&path, options()).unwrap();
        check(&mut s, &reference);
        for i in 0..=8192u16 {
            assert_eq!(
                s.contains_bytes(&i.to_be_bytes()).unwrap(),
                (4096..4096 + n).contains(&i)
            );
        }
    }
}

#[test]
fn damaged_block_or_metadata_stops_reads() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let mut s = Store::create(&path, Domain::new(8).unwrap(), options()).unwrap();
    s.assign(&[5], true).unwrap();
    s.sync().unwrap();
    drop(s);
    let mutate = |sql| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(sql)
            .unwrap()
    };
    mutate("UPDATE blocks SET data=zeroblob(6)");
    assert!(matches!(
        Store::open_checked(&path, options(), 1),
        Err(Error::Corrupt)
    ));
    let mut s = Store::open(&path, options()).unwrap();
    assert!(matches!(s.scan(|_| {}), Err(Error::Corrupt)));
    assert!(matches!(s.sync(), Err(Error::Reopen)));
    drop(s);
    mutate("UPDATE state SET data=zeroblob(27)");
    assert!(Store::open(&path, options()).is_err());
}

#[test]
fn receipt_and_bounded_export() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let d = Domain::new(1024).unwrap();
    let mut s = Store::create(&path, d, options()).unwrap();
    let high = [255; 128];
    s.assign(&high, true).unwrap();
    let ack = s.sync().unwrap();
    s.assign(&[0; 128], true).unwrap();
    assert!(matches!(
        s.to_packed(1),
        Err(Error::Key(sultanset::Error::OutputLimit))
    ));
    let copy = s.to_packed(2).unwrap();
    assert_eq!(copy.select(1), Some(high.to_vec()));
    drop(s);
    assert!(matches!(
        Store::open_checked(&path, options(), ack + 1),
        Err(Error::StaleGeneration { found: 1, .. })
    ));
    let mut s = Store::open_checked(&path, options(), ack).unwrap();
    assert_eq!(s.to_packed(1).unwrap().select(0), Some(high.to_vec()));
    assert_eq!(copy.cardinality(), &2.into());
}

#[test]
fn occupied_sidecar_names_prevent_creation() {
    let dir = tempfile::tempdir().unwrap();
    let d = Domain::new(8).unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        let path = dir.path().join("db");
        let sibling = dir.path().join(format!("db{suffix}"));
        std::fs::write(&sibling, b"keep").unwrap();
        assert!(
            matches!(Store::create(&path,d,options()),Err(Error::Io(e)) if e.kind()==std::io::ErrorKind::AlreadyExists)
        );
        assert!(!path.exists());
        assert_eq!(std::fs::read(&sibling).unwrap(), b"keep");
        std::fs::remove_file(&sibling).unwrap();
        #[cfg(unix)]
        {
            let missing = dir.path().join("missing");
            std::os::unix::fs::symlink(&missing, &sibling).unwrap();
            assert!(
                matches!(Store::create(&path,d,options()),Err(Error::Io(e)) if e.kind()==std::io::ErrorKind::AlreadyExists)
            );
            assert!(!path.exists() && !missing.exists());
            std::fs::remove_file(&sibling).unwrap();
        }
    }
    drop(Store::create(dir.path().join("db"), d, options()).unwrap());
    let db = Store::open(dir.path().join("db"), options()).unwrap();
    assert!(Store::open(dir.path().join("db"), options()).is_err());
    assert_eq!(db.generation().unwrap(), 0);
}

#[test]
fn a_database_in_use_would_block() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let busy = || {
        for result in [
            Store::open(&path, options()),
            Store::open_checked(&path, options(), 0),
        ] {
            assert!(
                matches!(&result, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock),
                "{result:?}"
            );
        }
    };
    let mut db = Store::create(&path, Domain::new(8).unwrap(), options()).unwrap();
    busy();
    db.assign(&[1], true).unwrap();
    busy();
    db.sync().unwrap();
    busy();
    drop(db);
    Store::open_checked(&path, options(), 1).unwrap();
    // Damage is not contention.
    std::fs::write(&path, [7; 4096]).unwrap();
    assert!(
        matches!(Store::open(&path, options()), Err(Error::Io(e)) if e.kind() != std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn debug_output_omits_members_and_paths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private-name");
    let mut db = Store::create(&path, Domain::new(64).unwrap(), options()).unwrap();
    db.assign(&[0xab; 8], true).unwrap();
    let text = format!("{db:?}");
    assert!(text.contains("count: 1") && text.contains("pending_changes: 1"));
    // 171 is the byte of the only key.
    assert!(
        !text.contains("171") && !text.contains("private-name"),
        "{text}"
    );
    assert!(format!("{:?}", options()).contains("max_changes"));
}
