use super::*;

#[test]
fn consumer_stop_does_not_validate_or_poison_an_unread_corrupt_tail() {
    for reverse in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = ["a", "b"].map(|name| {
            Store::create(
                dir.path().join(name),
                Domain::new(16).unwrap(),
                Options::default(),
            )
            .unwrap()
        });
        a.assign(&[32, 0], true).unwrap();
        a.sync().unwrap();
        a.db.execute(
            "UPDATE blocks SET data=zeroblob(6) WHERE prefix=x'2000'",
            [],
        )
        .unwrap();
        a.assign(&[0, 1], true).unwrap();
        b.assign(&[0, 2], true).unwrap();
        let (old, new) = if reverse {
            (&mut b, &mut a)
        } else {
            (&mut a, &mut b)
        };
        #[cfg(feature = "metrics")]
        let before = (old.block_reads(), new.block_reads());
        let stopped = old.try_scan_changes(new, |k, _| Err(k.to_vec()));
        assert!(matches!(stopped, Err(ScanError::Consumer(key)) if key == [0, 1]));
        #[cfg(feature = "metrics")]
        assert_eq!(
            (old.block_reads() - before.0, new.block_reads() - before.1),
            (1, 1)
        );
        assert_eq!(old.generation().unwrap() + new.generation().unwrap(), 1);
        let full = old.try_scan_changes(new, |_, _| Ok::<_, ()>(()));
        assert!(matches!(full, Err(ScanError::Store(Error::Corrupt))));
        assert!(matches!(a.sync(), Err(Error::Reopen)));
        assert_eq!(b.sync().unwrap(), 1);
    }
}

#[test]
fn paired_count_isolates_setup_flush_row_and_aggregate_failures() {
    check_paired_failures(|a, b| a.intersection_count_with_store(b).map(drop));
    check_paired_failures(|a, b| a.compare(b).map(drop));
    check_paired_failures(|a, b| a.scan_changes(b, |_, _| {}).map(drop));
}

#[test]
fn changes_before_a_bad_tail_or_final_recount_are_provisional() {
    for reverse in [false, true] {
        for bad_row in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let [mut a, mut b] = ["a", "b"].map(|name| {
                Store::create(
                    dir.path().join(name),
                    Domain::new(16).unwrap(),
                    Options::default(),
                )
                .unwrap()
            });
            for key in [0u16, 4096, 8192] {
                a.assign(&key.to_be_bytes(), true).unwrap();
            }
            a.sync().unwrap();
            b.assign(&[0, 1], true).unwrap();
            if bad_row {
                a.db.execute(
                    "UPDATE blocks SET data=zeroblob(6) WHERE prefix=x'2000'",
                    [],
                )
                .unwrap();
            } else {
                a.count += 1;
            }
            let mut seen = Vec::new();
            let (old, new) = if reverse {
                (&mut b, &mut a)
            } else {
                (&mut a, &mut b)
            };
            let result = old.scan_changes(new, |k, c| {
                seen.push((u16::from_be_bytes(k.try_into().unwrap()), c))
            });
            assert!(matches!(result, Err(Error::Corrupt)));
            let (out, into) = if reverse {
                (Change::Added, Change::Removed)
            } else {
                (Change::Removed, Change::Added)
            };
            let expected = [(0, out), (1, into), (4096, out), (8192, out)];
            assert_eq!(seen, expected[..if bad_row { 3 } else { 4 }]);
            assert!(matches!(a.sync(), Err(Error::Reopen)));
            assert_eq!(b.sync().unwrap(), 1);
        }
    }
}

#[test]
fn unwinding_change_callback_requires_reopening_both_handles() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = ["a", "b"].map(|name| {
        Store::create(
            dir.path().join(name),
            Domain::new(8).unwrap(),
            Options::default(),
        )
        .unwrap()
    });
    a.assign(&[1], true).unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        a.scan_changes(&mut b, |_, _| panic!("callback"))
    }));
    assert!(panic.is_err());
    for store in [&mut a, &mut b] {
        assert!(matches!(store.sync(), Err(Error::Reopen)));
    }
}

fn check_paired_failures(query: impl Fn(&mut Store, &mut Store) -> Result<()>) {
    for reverse in [false, true] {
        for fault in [
            "prepare",
            "flush",
            "tail",
            "empty_peer",
            "too_many",
            "too_few",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let make = |name| {
                Store::create(
                    dir.path().join(name),
                    Domain::new(16).unwrap(),
                    Options::default(),
                )
                .unwrap()
            };
            let (mut bad, mut good) = (make("bad"), make("good"));
            for k in [0u16, 8192] {
                bad.assign(&k.to_be_bytes(), true).unwrap();
            }
            bad.sync().unwrap();
            if fault != "empty_peer" {
                good.assign(&[0, 0], true).unwrap();
            }
            match fault {
                "prepare" => bad.db.execute_batch("DROP TABLE blocks").unwrap(),
                "flush" => {
                    bad.assign(&[0, 1], true).unwrap();
                    bad.db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON blocks BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
                }
                "tail" | "empty_peer" => {
                    bad.db
                        .execute(
                            "UPDATE blocks SET data=zeroblob(6) WHERE prefix=x'2000'",
                            [],
                        )
                        .unwrap();
                }
                "too_many" => bad.count = 1,
                "too_few" => bad.count = 3,
                _ => unreachable!(),
            }
            let result = if reverse {
                query(&mut bad, &mut good)
            } else {
                query(&mut good, &mut bad)
            };
            if matches!(fault, "prepare" | "flush") {
                assert!(matches!(result, Err(Error::Sql(_))));
            } else {
                assert!(matches!(result, Err(Error::Corrupt)));
            }
            assert!(matches!(bad.sync(), Err(Error::Reopen)));
            assert!(matches!(query(&mut good, &mut bad), Err(Error::Reopen)));
            assert_eq!(good.generation().unwrap(), 0);
            good.assign(&[0, 1], true).unwrap();
            assert_eq!(good.sync().unwrap(), 1);
            drop(good);
            let mut recovered =
                Store::open_checked(dir.path().join("good"), Options::default(), 1).unwrap();
            assert!(recovered.contains_bytes(&[0, 1]).unwrap());
            assert_eq!(
                recovered.contains_bytes(&[0, 0]).unwrap(),
                fault != "empty_peer"
            );
        }
    }
}

#[test]
fn direct_count_checks_the_tail_even_when_resident_is_exhausted() {
    let dir = tempfile::tempdir().unwrap();
    let d = Domain::new(16).unwrap();
    for (i, keys) in [&[][..], &[0u64], &[1u64]].into_iter().enumerate() {
        let path = dir.path().join(i.to_string());
        let mut s = Store::create(&path, d, Options::default()).unwrap();
        for k in [0u16, 8192] {
            s.assign(&k.to_be_bytes(), true).unwrap();
        }
        s.sync().unwrap();
        s.db.execute(
            "UPDATE blocks SET data=zeroblob(6) WHERE prefix=x'2000'",
            [],
        )
        .unwrap();
        drop(s);
        let mut s = Store::open(&path, Options::default()).unwrap();
        let b = sultanset::Set::from_u64(d, keys).unwrap();
        assert_eq!(
            s.intersection_count_by_probe(&b).unwrap(),
            u64::from(keys.contains(&0)).into()
        );
        assert!(matches!(s.intersection_count(&b), Err(Error::Corrupt)));
        assert!(matches!(
            s.intersection_count_by_probe(&b),
            Err(Error::Reopen)
        ));
        drop(s);
        let mut reopened = Store::open(path, Options::default()).unwrap();
        let bad = sultanset::Set::from_u64(d, &[8192]).unwrap();
        assert!(matches!(
            reopened.intersection_count_by_probe(&bad),
            Err(Error::Corrupt)
        ));
        assert!(matches!(
            reopened.intersection_count(&b),
            Err(Error::Reopen)
        ));
    }
}

#[test]
fn full_intersection_checks_the_metadata_count() {
    let dir = tempfile::tempdir().unwrap();
    let d = Domain::new(8).unwrap();
    let mut s = Store::create(dir.path().join("bad"), d, Options::default()).unwrap();
    s.count = 1;
    let empty = sultanset::Set::from_u64(d, &[]).unwrap();
    assert!(matches!(s.intersection_count(&empty), Err(Error::Corrupt)));
    assert!(matches!(s.sync(), Err(Error::Reopen)));
}

#[test]
fn scan_rejects_malformed_rows_before_visiting_them() {
    // Supply a valid checksum even for impossible encodings. The row
    // reader must check the contents in addition to the checksum.
    let row = |prefix: &[u8], payload: &[u8]| {
        let crc = crc32fast::hash(&[prefix, payload].concat());
        [payload, &crc.to_be_bytes()].concat()
    };
    let prefix = [0x10, 0];
    let mut too_sparse = [0u8; 512];
    too_sparse[..31].fill(255);
    too_sparse[31] = 127; // 255 set bits require an array.
    let cases = [
        (prefix, row(&prefix, &[0, 2, 0, 2])), // duplicate
        (prefix, row(&prefix, &[0, 3, 0, 2])), // descending
        (prefix, row(&prefix, &[0x10, 0])),    // slot 4096
        (prefix, row(&prefix, &[0, 4])),       // excluded endpoint
        (prefix, row(&prefix, &too_sparse)),
        ([0x10, 1], row(&[0x10, 1], &[0, 0])), // unaligned prefix
        (prefix, row(&[0, 0], &[0, 0])),       // CRC for another prefix
    ];
    for (key, data) in cases {
        let dir = tempfile::tempdir().unwrap();
        let d = Domain::with_len(13, if data.len() == 516 { 8192 } else { 4100 }).unwrap();
        let mut db = Store::create(dir.path().join("bad"), d, Options::default()).unwrap();
        db.db
            .execute(
                "INSERT INTO blocks VALUES(?1,?2)",
                params![key.as_slice(), data],
            )
            .unwrap();
        // Permit all possible slot counts so the aggregate check alone
        // cannot hide a callback on an invalid row.
        db.count = 4096;
        assert!(matches!(
            db.scan(|_| panic!("invalid row escaped")),
            Err(Error::Corrupt)
        ));
        assert!(matches!(db.sync(), Err(Error::Reopen)));
    }
}

#[test]
fn non_blob_columns_fail_closed() {
    for row in [
        "SELECT 0 AS prefix, x'00' AS data",
        "SELECT x'00' AS prefix, 0 AS data",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Store::create(
            dir.path().join("bad"),
            Domain::new(8).unwrap(),
            Options::default(),
        )
        .unwrap();
        // Simulate an incompatible schema, bypassing the normal STRICT table.
        db.db
            .execute_batch(&format!("DROP TABLE blocks; CREATE VIEW blocks AS {row}"))
            .unwrap();
        db.count = 1;
        assert!(matches!(db.to_packed(1), Err(Error::Corrupt)));
        assert!(matches!(db.generation(), Err(Error::Reopen)));
    }
}

#[test]
fn scan_rejects_excess_slots_before_visiting_the_block() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::create(
        dir.path().join("db"),
        Domain::new(16).unwrap(),
        Options::default(),
    )
    .unwrap();
    for value in [1u16, 4096, 4097] {
        s.assign(&value.to_be_bytes(), true).unwrap();
    }
    s.sync().unwrap();
    s.count = 2;
    let mut prefix = Vec::new();
    let result = s.scan(|k| prefix.extend_from_slice(k));
    assert!(matches!(result, Err(Error::Corrupt)));
    assert_eq!(prefix, 1u16.to_be_bytes());
    assert!(matches!(s.sync(), Err(Error::Reopen)));
}

#[test]
fn packed_export_fails_closed_on_stale_counts_or_late_damage() {
    for count in [0, 1, 2, 3] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::create(
            dir.path().join("db"),
            Domain::new(16).unwrap(),
            Options::default(),
        )
        .unwrap();
        for value in [0u16, 4096] {
            s.assign(&value.to_be_bytes(), true).unwrap();
        }
        s.sync().unwrap();
        if count == 2 {
            s.db.execute(
                "UPDATE blocks SET data=zeroblob(6) WHERE prefix=x'1000'",
                [],
            )
            .unwrap();
        } else {
            s.count = count;
        }
        assert!(matches!(s.to_packed(count as usize), Err(Error::Corrupt)));
        assert!(matches!(s.to_packed(5), Err(Error::Reopen)));
    }
}

#[test]
fn packed_budget_errors_precede_scanning_and_allow_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::create(
        dir.path().join("db"),
        Domain::new(1024).unwrap(),
        Options::default(),
    )
    .unwrap();
    s.count = usize::MAX as u64;
    assert!(matches!(
        s.to_packed(0),
        Err(Error::Key(sultanset::Error::OutputLimit))
    ));
    assert!(matches!(
        s.to_packed(usize::MAX),
        Err(Error::Key(sultanset::Error::Capacity))
    ));
    s.count = 0;
    assert_eq!(s.to_packed(0).unwrap().cardinality(), &0.into());
}

#[test]
fn page_limit_aborts_batch() {
    for grouped in [false, true] {
        check_disk_full(grouped);
    }
}

fn check_disk_full(grouped: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full");
    let opts = Options::default();
    let mut s = Store::create(&path, Domain::new(64).unwrap(), opts).unwrap();
    s.assign(&0u64.to_be_bytes(), true).unwrap();
    s.sync().unwrap();
    let pages: u32 =
        s.db.query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap();
    s.db.pragma_update(None, "max_page_count", pages).unwrap();
    let err = if grouped {
        let keys: Vec<_> = (1..10000u64)
            .rev()
            .map(|i| (i << 16).to_be_bytes())
            .collect();
        let edits: Vec<_> = keys.iter().map(|k| (k.as_slice(), true)).collect();
        s.assign_batch(&edits).unwrap_err()
    } else {
        (1..10000u64)
            .try_for_each(|i| s.assign(&(i << 16).to_be_bytes(), true).map(|_| ()))
            .unwrap_err()
    };
    assert!(
        matches!(err,Error::Sql(ref e) if e.sqlite_error_code()==Some(rusqlite::ErrorCode::DiskFull)),
        "{err:?}"
    );
    assert!(matches!(s.sync(), Err(Error::Reopen)));
    drop(s);
    let mut s = Store::open(path, opts).unwrap();
    assert_eq!(s.generation().unwrap(), 1);
    assert_eq!(s.cardinality().unwrap(), 1.into());
    s.scan(|k| assert_eq!(k, 0u64.to_be_bytes())).unwrap();
}

#[test]
fn failed_commit_is_not_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commit");
    let opts = Options::default();
    let mut s = Store::create(&path, Domain::new(8).unwrap(), opts).unwrap();
    // A deferred constraint fails at COMMIT, after the metadata write.
    s.db.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE fault(n INTEGER REFERENCES state(id) DEFERRABLE INITIALLY DEFERRED);").unwrap();
    s.assign(&[42], true).unwrap();
    s.db.execute("INSERT INTO fault VALUES(2)", []).unwrap();
    assert!(matches!(s.sync(), Err(Error::Sql(_))));
    assert!(matches!(s.cardinality(), Err(Error::Reopen)));
    assert!(matches!(s.assign(&[9], true), Err(Error::Reopen)));
    assert!(matches!(s.assign_batch(&[]), Err(Error::Reopen)));
    drop(s);
    let mut s = Store::open(path, opts).unwrap();
    assert_eq!(s.generation().unwrap(), 0);
    assert!(!s.contains_bytes(&[42]).unwrap());
}

#[test]
fn initialization_errors_and_late_collisions_preserve_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stock");
    let result = Store::create_with(&path, Options::default(), |db| {
        db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE unfinished(x)")?;
        Err(Error::Corrupt)
    });
    assert!(matches!(result, Err(Error::Corrupt)));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    let result = Store::create_with(&path, Options::default(), |db| {
        db.execute_batch("CREATE TABLE finished(x)")?;
        std::fs::write(&path, b"someone else's file").unwrap();
        Ok(())
    });
    assert!(matches!(result,Err(Error::Io(e)) if e.kind()==std::io::ErrorKind::AlreadyExists));
    assert_eq!(std::fs::read(&path).unwrap(), b"someone else's file");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
}

#[test]
fn refusals_precede_staging_and_initialization() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("taken"), b"keep").unwrap();
    std::fs::write(dir.path().join("logged-wal"), b"keep").unwrap();
    for name in ["taken", "logged", "db-wal", "db/"] {
        let path = dir.path().join(name);
        let result = Store::create_with(&path, Options::default(), |_| panic!("staged {name}"));
        assert!(matches!(result, Err(Error::Io(_))));
        assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    }
}

// Drop the key on an open handle, then store 21 checksummed rows of two
// slots under one prefix. The metadata count of 42 matches their total.
#[test]
fn repeated_prefixes_stop_every_full_read_after_one_block() {
    type Read = fn(&mut Store, &mut Store) -> Result<()>;
    let reads: &[(bool, Read)] = &[
        (false, |bad, _| {
            let mut seen = Vec::new();
            let result = bad.scan(|k| seen.push(k[1]));
            assert_eq!(seen, [0, 1]);
            result
        }),
        (false, |bad, _| bad.to_packed(42).map(drop)),
        (false, |bad, _| {
            let keys = sultanset::Set::from_u64(bad.domain(), &[0, 5]).unwrap();
            bad.intersection_count(&keys).map(drop)
        }),
        (true, |a, b| a.intersection_count_with_store(b).map(drop)),
        (true, |a, b| a.compare(b).map(drop)),
        (true, |a, b| {
            let mut seen = 0;
            let result = a.scan_changes(b, |_, _| seen += 1);
            // The peer holds one of the two keys in the first block.
            assert_eq!(seen, 1);
            result.map(drop)
        }),
        #[cfg(feature = "change-files")]
        (true, |a, b| a.plan_changes(b).map(drop)),
        #[cfg(feature = "change-files")]
        (true, |a, b| {
            for write in [Store::write_changes, Store::write_packed_changes] {
                let mut out = Vec::new();
                match write(a, b, &mut out, u64::MAX) {
                    Err(ScanError::Store(Error::Corrupt)) => assert!(out.is_empty()),
                    Err(ScanError::Store(Error::Reopen)) => (),
                    result => panic!("{result:?}"),
                }
            }
            Err(Error::Corrupt)
        }),
    ];
    for &(paired, read) in reads {
        for reverse in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let [mut bad, mut good] = ["bad", "good"].map(|name| {
                Store::create(
                    dir.path().join(name),
                    Domain::new(16).unwrap(),
                    Options::default(),
                )
                .unwrap()
            });
            good.assign(&[0, 1], true).unwrap();
            bad.db
                .execute_batch("DROP TABLE blocks; CREATE TABLE blocks(prefix BLOB, data BLOB)")
                .unwrap();
            for i in 0..21u8 {
                let mut data = vec![0, 2 * i, 0, 2 * i + 1];
                let crc = crc32fast::hash(&[&[0, 0], &data[..]].concat());
                data.extend(crc.to_be_bytes());
                bad.db
                    .execute("INSERT INTO blocks VALUES(x'0000',?1)", [data])
                    .unwrap();
            }
            bad.count = 42;
            let result = if paired && reverse {
                read(&mut good, &mut bad)
            } else {
                read(&mut bad, &mut good)
            };
            assert!(matches!(result, Err(Error::Corrupt)));
            assert!(matches!(bad.sync(), Err(Error::Reopen)));
            assert_eq!(good.sync().unwrap(), 1);
        }
    }
}
