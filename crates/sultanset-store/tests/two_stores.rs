use std::collections::BTreeSet;
use sultanset::{Domain, Error as KeyError};
use sultanset_store::{Change, Error, Options, ScanError, Store, StoreComparison};

fn check_stream<T: Ord + AsRef<[u8]>>(
    a: &mut Store,
    b: &mut Store,
    x: &BTreeSet<T>,
    y: &BTreeSet<T>,
) {
    let mut expected = x.symmetric_difference(y);
    let summary = a
        .scan_changes(b, |key, change| {
            let next = expected.next().expect("extra change");
            assert_eq!(key, next.as_ref());
            assert_eq!(
                change,
                if x.contains(next) {
                    Change::Removed
                } else {
                    Change::Added
                }
            );
        })
        .unwrap();
    assert!(expected.next().is_none());
    check(summary, x, y);
}

fn check<T: Ord>(c: StoreComparison, x: &BTreeSet<T>, y: &BTreeSet<T>) {
    let count = |n: usize| sultanset::Count::from(n as u64);
    assert_eq!(c.left_count(), count(x.len()));
    assert_eq!(c.right_count(), count(y.len()));
    assert_eq!(c.intersection_count(), count(x.intersection(y).count()));
    assert_eq!(c.union_count(), count(x.union(y).count()));
    assert_eq!(c.left_only_count(), count(x.difference(y).count()));
    assert_eq!(c.right_only_count(), count(y.difference(x).count()));
    assert_eq!(
        c.symmetric_difference_count(),
        count(x.symmetric_difference(y).count())
    );
    assert_eq!(c.left_is_subset(), x.is_subset(y));
    assert_eq!(c.right_is_subset(), y.is_subset(x));
    assert_eq!(c.is_equal(), x == y);
    assert_eq!(c.is_disjoint(), x.is_disjoint(y));
}

fn pair(dir: &tempfile::TempDir, domain: Domain) -> [Store; 2] {
    ["left", "right"]
        .map(|name| Store::create(dir.path().join(name), domain, Options::default()).unwrap())
}

#[test]
fn exhaustive_three_bit_masks_including_empty_and_pending_deletes() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(&dir, Domain::new(3).unwrap());
    let sets: Vec<BTreeSet<_>> = (0..256)
        .map(|mask| {
            (0..8)
                .filter(|i| mask & (1 << i) != 0)
                .map(|i| [i])
                .collect()
        })
        .collect();
    for x in 0u16..256 {
        for bit in 0..8 {
            a.assign(&[bit], x & (1 << bit) != 0).unwrap();
        }
        for y in 0u16..256 {
            for bit in 0..8 {
                b.assign(&[bit], y & (1 << bit) != 0).unwrap();
            }
            let expected = u64::from((x & y).count_ones());
            check_stream(&mut a, &mut b, &sets[x as usize], &sets[y as usize]);
            check(
                a.compare(&mut b).unwrap(),
                &sets[x as usize],
                &sets[y as usize],
            );
            assert_eq!(
                a.intersection_count_with_store(&mut b).unwrap(),
                expected.into()
            );
        }
        b.sync().unwrap();
    }
}

#[test]
fn stop_at_every_position_then_retry_and_commit_pending_edits() {
    for reverse in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = pair(&dir, Domain::new(16).unwrap());
        for key in [0u16, 2, 63, 64, 4096, 8192, 8193, 12288] {
            a.assign(&key.to_be_bytes(), true).unwrap();
        }
        for key in [1u16, 63, 6144] {
            b.assign(&key.to_be_bytes(), true).unwrap();
        }
        let (old, new) = if reverse {
            (&mut b, &mut a)
        } else {
            (&mut a, &mut b)
        };
        let keys = [0u16, 1, 2, 64, 4096, 6144, 8192, 8193, 12288];
        for stop in 0..keys.len() {
            let mut calls = 0;
            let result = old.try_scan_changes(new, |key, change| {
                assert_eq!(key, keys[calls].to_be_bytes());
                let added = matches!(keys[calls], 1 | 6144) ^ reverse;
                assert_eq!(change == Change::Added, added);
                calls += 1;
                if calls == stop + 1 {
                    Err(Error::Corrupt)
                } else {
                    Ok(())
                }
            });
            // The same error type as the store must retain its origin.
            assert!(matches!(result, Err(ScanError::Consumer(Error::Corrupt))));
            assert_eq!(calls, stop + 1);
        }
        let c = old.try_scan_changes(new, |_, _| Ok::<_, ()>(())).unwrap();
        assert_eq!(c.symmetric_difference_count(), 9.into());
        for store in [&mut a, &mut b] {
            assert_eq!(store.generation().unwrap(), 0);
            assert_eq!(store.sync().unwrap(), 1);
        }
        drop((a, b));
        for (name, n) in [("left", 8), ("right", 3)] {
            let recovered =
                Store::open_checked(dir.path().join(name), Options::default(), 1).unwrap();
            assert_eq!(recovered.cardinality().unwrap(), n.into());
        }
    }
}

#[test]
fn unequal_domains_do_not_flush_or_poison() {
    for d in [Domain::new(15).unwrap(), Domain::with_len(16, 42).unwrap()] {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Store::create(
            dir.path().join("a"),
            Domain::new(16).unwrap(),
            Options::default(),
        )
        .unwrap();
        let mut b = Store::create(dir.path().join("b"), d, Options::default()).unwrap();
        for s in [&mut a, &mut b] {
            s.assign(&[0, 1], true).unwrap();
        }
        assert!(matches!(
            a.scan_changes(&mut b, |_, _| panic!("domain mismatch")),
            Err(Error::Key(KeyError::WrongDomain))
        ));
        assert!(matches!(
            a.compare(&mut b),
            Err(Error::Key(KeyError::WrongDomain))
        ));
        assert!(matches!(
            a.intersection_count_with_store(&mut b),
            Err(Error::Key(KeyError::WrongDomain))
        ));
        for s in [&mut a, &mut b] {
            #[cfg(feature = "metrics")]
            assert_eq!(s.block_flushes(), 0);
            assert_eq!(s.sync().unwrap(), 1);
        }
    }
}

#[test]
fn interleaved_blocks_boundary_slots_and_wide_maxima() {
    for w in [16, 57, 64, 257, 1024] {
        let dir = tempfile::tempdir().unwrap();
        let d = Domain::new(w).unwrap();
        let [mut a, mut b] = pair(&dir, d);
        let key = |value: u16| {
            let mut k = vec![255; d.byte_len()];
            k[0] >>= d.byte_len() * 8 - w;
            k[d.byte_len() - 2..].copy_from_slice(&value.to_be_bytes());
            k
        };
        let x: BTreeSet<_> = (0..255)
            .chain(8192..12288)
            .chain(16384..16640)
            .chain([32768, 65535])
            .map(key)
            .collect();
        let y: BTreeSet<_> = (0..256)
            .chain([4096, 8192, 8255, 8256, 12287, 12288])
            .chain(16384..16639)
            .chain([24576, 65534, 65535])
            .map(key)
            .collect();
        for (s, values) in [(&mut a, &x), (&mut b, &y)] {
            for k in values {
                s.assign(k, true).unwrap();
            }
            assert!(matches!(
                s.to_packed(1),
                Err(Error::Key(KeyError::OutputLimit))
            ));
        }
        let hits = x.intersection(&y).count() as u64;
        check_stream(&mut a, &mut b, &x, &y);
        check_stream(&mut b, &mut a, &y, &x);
        let before = a.compare(&mut b).unwrap();
        check(b.compare(&mut a).unwrap(), &y, &x);
        assert_eq!(
            a.intersection_count_with_store(&mut b).unwrap(),
            hits.into()
        );
        assert_eq!(
            b.intersection_count_with_store(&mut a).unwrap(),
            hits.into()
        );
        a.sync().unwrap();
        b.sync().unwrap();
        a.assign(&key(65535), false).unwrap();
        assert_eq!(
            b.intersection_count_with_store(&mut a).unwrap(),
            (hits - 1).into()
        );
        b.assign(&key(32768), true).unwrap();
        let mut edited_x = x.clone();
        edited_x.remove(&key(65535));
        let mut edited_y = y.clone();
        edited_y.insert(key(32768));
        check_stream(&mut a, &mut b, &edited_x, &edited_y);
        assert_eq!(
            a.intersection_count_with_store(&mut b).unwrap(),
            hits.into()
        );
        assert_eq!(b.sync().unwrap(), 2);
        drop(a);
        let mut restored = Store::open(dir.path().join("left"), Options::default()).unwrap();
        check(before, &x, &y);
        check(restored.compare(&mut b).unwrap(), &x, &edited_y);
        assert_eq!(restored.generation().unwrap(), 1);
        assert_eq!(
            restored.intersection_count_with_store(&mut b).unwrap(),
            (hits + 1).into()
        );
    }
}

#[test]
fn clipped_domain_and_disjoint_tails() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(&dir, Domain::with_len(16, 16385).unwrap());
    for k in [0u16, 8192, 16384] {
        a.assign(&k.to_be_bytes(), true).unwrap();
    }
    for k in [4096u16, 12288] {
        b.assign(&k.to_be_bytes(), true).unwrap();
    }
    let x = [0u16, 8192, 16384]
        .into_iter()
        .map(u16::to_be_bytes)
        .collect();
    let y = [4096u16, 12288].into_iter().map(u16::to_be_bytes).collect();
    check_stream(&mut a, &mut b, &x, &y);
    check_stream(&mut b, &mut a, &y, &x);
    #[cfg(feature = "metrics")]
    let before = (a.block_reads(), b.block_reads());
    let result = a.compare(&mut b).unwrap();
    assert!(result.is_disjoint());
    assert_eq!(result.union_count(), 5.into());
    #[cfg(feature = "metrics")]
    {
        assert_eq!(
            (a.block_reads() - before.0, b.block_reads() - before.1),
            (3, 2)
        );
        assert_eq!((a.block_flushes(), b.block_flushes()), (3, 2));
    }
    #[cfg(feature = "metrics")]
    let before = (a.block_reads(), b.block_reads());
    assert_eq!(a.intersection_count_with_store(&mut b).unwrap(), 0.into());
    #[cfg(feature = "metrics")]
    assert_eq!(
        (a.block_reads() - before.0, b.block_reads() - before.1),
        (3, 2)
    );
    b.assign(&16384u16.to_be_bytes(), true).unwrap();
    assert_eq!(b.intersection_count_with_store(&mut a).unwrap(), 1.into());
}
