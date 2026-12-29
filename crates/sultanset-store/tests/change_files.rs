#![cfg(feature = "change-files")]

use std::{fs, io, path::Path};
use sultanset::Domain;
use sultanset_store::{Change, ChangeFile, Options, ScanError, Store};

fn pair(dir: &Path, domain: Domain) -> [Store; 2] {
    ["old", "new"].map(|name| Store::create(dir.join(name), domain, Options::default()).unwrap())
}

// Construct independent fixtures, including structurally invalid files with a good CRC.
fn frame(width: u16, length: &[u8], records: &[u8], count: u64) -> Vec<u8> {
    let mut v = b"SDC2".to_vec();
    v.extend(width.to_be_bytes());
    v.push(length.len() as u8);
    v.extend(length);
    v.extend(records);
    v.extend(count.to_be_bytes());
    v.extend(crc32fast::hash(&v).to_be_bytes());
    v
}

#[test]
fn every_truncation_and_single_bit_error_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let good = frame(9, &[1, 44], &[0, 0, 2, 1, 1, 43], 2);
    let read = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        ChangeFile::open(&path, u64::MAX)?.scan(|_, _| Ok(()))
    };
    assert_eq!(read(&good).unwrap(), 2);
    for n in 0..good.len() {
        assert!(read(&good[..n]).is_err(), "prefix {n}");
    }
    for i in 0..good.len() * 8 {
        let mut bad = good.clone();
        bad[i / 8] ^= 1 << (i % 8);
        assert!(read(&bad).is_err(), "bit {i}");
    }
    let mut missing = good.clone();
    missing.drain(12..15);
    assert!(read(&missing).is_err());
    for suffix in [&[0][..], &[0, 0, 0], &good] {
        assert!(read(&[&good[..], suffix].concat()).is_err());
    }
}

#[test]
fn valid_crc_does_not_excuse_invalid_records_or_header() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    for bad in [
        frame(0, &[1], &[], 0),
        frame(1025, &[1], &[], 0),
        frame(9, &[], &[], 0),
        frame(9, &[0, 9], &[], 0),
        frame(9, &[2, 1], &[], 0),
        frame(9, &[2, 0], &[1, 2, 0], 1),   // high padding
        frame(9, &[1, 44], &[1, 1, 44], 1), // at exclusive limit
        frame(9, &[1, 44], &[2, 0, 0], 1),
        frame(9, &[1, 44], &[0, 0, 1, 1, 0, 1], 2),
        frame(9, &[1, 44], &[1, 0, 2, 1, 0, 1], 2),
        frame(9, &[1, 44], &[0, 0], 1),
        frame(9, &[1, 44], &[0, 0, 1], 0),
        frame(9, &[1, 44], &[], u64::MAX),
        frame(8, &[0], &[0, 0], 1),
    ] {
        fs::write(&path, bad).unwrap();
        assert!(
            ChangeFile::open(&path, u64::MAX)
                .and_then(|f| f.scan(|_, _| Ok(())))
                .is_err()
        );
    }
}

#[test]
fn verification_requires_exact_events_but_cannot_identify_unchanged_members() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let d = Domain::with_len(8, 42).unwrap();
    let [mut a, mut b] = pair(dir.path(), d);
    a.assign(&[1], true).unwrap();
    b.assign(&[3], true).unwrap();
    let open = || ChangeFile::open(&path, 100).unwrap();
    for other in [
        frame(8, &[41], &[0, 1, 1, 3], 2),
        frame(7, &[42], &[0, 1, 1, 3], 2),
        frame(8, &[42], &[1, 1, 0, 3], 2),
        frame(8, &[42], &[0, 2, 1, 3], 2),
        frame(8, &[42], &[0, 1], 1),
        frame(8, &[42], &[0, 1, 1, 3, 0, 4], 3),
    ] {
        fs::write(&path, other).unwrap();
        open().scan(|_, _| Ok(())).unwrap();
        assert!(matches!(
            open().verify(&mut a, &mut b),
            Err(ScanError::Consumer(_))
        ));
    }
    let good = frame(8, &[42], &[0, 1, 1, 3], 2);
    fs::write(&path, &good).unwrap();
    assert_eq!(open().domain(), d);
    assert!(open().verify(&mut b, &mut a).is_err());
    assert!(open().verify(&mut a, &mut b).unwrap().is_disjoint());
    for store in [&mut a, &mut b] {
        store.assign(&[4], true).unwrap();
        assert_eq!(store.generation().unwrap(), 0);
    }
    assert_eq!(
        open().verify(&mut a, &mut b).unwrap().intersection_count(),
        1.into()
    );
    let mut damaged = good;
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&path, damaged).unwrap();
    let mut calls = 0;
    assert!(
        open()
            .scan(|_, _| {
                calls += 1;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(calls, 2);
    assert!(
        open()
            .scan(|_, _| Err(io::Error::other("stop")))
            .unwrap_err()
            .to_string()
            == "stop"
    );
    assert!(matches!(
        open().verify(&mut a, &mut b),
        Err(ScanError::Consumer(_))
    ));
    assert_eq!((a.sync().unwrap(), b.sync().unwrap()), (1, 1));
}

#[test]
fn wide_round_trip_across_buffers_and_exact_budgets() {
    for w in [1, 8, 12, 64, 257, 1024] {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = pair(dir.path(), Domain::new(w).unwrap());
        let path = dir.path().join("changes");
        let len = a.domain().byte_len();
        let n = 4096.min(1usize << w.min(12));
        let mut records = Vec::new();
        for i in 0..n {
            let mut k = vec![255; len];
            k[0] >>= len * 8 - w;
            k[len - 1] = i as u8;
            if len > 1 {
                k[len - 2] = (k[len - 2] & 0xf0) | (i >> 8) as u8;
            }
            let store = if i % 2 == 0 { &mut a } else { &mut b };
            store.assign(&k, true).unwrap();
            records.push((i % 2) as u8);
            records.extend(k);
        }
        let expected = frame(
            w as u16,
            &a.domain().length().to_be_bytes(),
            &records,
            n as u64,
        );
        let size = expected.len() as u64;
        assert!(
            matches!(a.publish_changes(&mut b,&path,size-1), Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge)
        );
        assert!(!path.exists());
        a.publish_changes(&mut b, &path, size).unwrap();
        assert_eq!(fs::read(&path).unwrap(), expected);
        assert!(
            matches!(ChangeFile::open(&path,size-1),Err(e) if e.kind()==io::ErrorKind::FileTooLarge)
        );
        let mut chunks = records.chunks_exact(len + 1);
        let count = ChangeFile::open(&path, size)
            .unwrap()
            .scan(|key, change| {
                let next = chunks.next().unwrap();
                assert_eq!(key, &next[1..]);
                assert_eq!(change == Change::Added, next[0] == 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(count, n as u64);
        assert!(chunks.next().is_none());
        ChangeFile::open(&path, size)
            .unwrap()
            .verify(&mut a, &mut b)
            .unwrap();
    }
}

#[test]
fn missing_whole_legacy_record_requires_pair_verification() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let [mut a, mut b] = pair(dir.path(), Domain::new(8).unwrap());
    a.assign(&[0], true).unwrap();
    b.assign(&[255], true).unwrap();
    a.publish_changes_v1(&mut b, &path, 100).unwrap();
    let open = || ChangeFile::open_v1(&path, 100).unwrap();
    open().verify(&mut a, &mut b).unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() - 2]).unwrap();
    assert_eq!(open().scan(|_, _| Ok(())).unwrap(), 1);
    assert!(matches!(
        open().verify(&mut a, &mut b),
        Err(ScanError::Consumer(_))
    ));
}

#[test]
fn empty_and_legacy_files_require_the_selected_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let [mut a, mut b] = pair(dir.path(), Domain::with_len(1024, 0).unwrap());
    a.publish_changes(&mut b, &path, 20).unwrap();
    assert!(ChangeFile::open_v1(&path, 20).is_err());
    assert!(
        ChangeFile::open(&path, 20)
            .unwrap()
            .verify(&mut a, &mut b)
            .unwrap()
            .is_equal()
    );
    let legacy = dir.path().join("legacy");
    a.publish_changes_v1(&mut b, &legacy, 8).unwrap();
    assert!(ChangeFile::open(&legacy, 8).is_err());
    assert!(
        ChangeFile::open_v1(&legacy, 8)
            .unwrap()
            .verify(&mut a, &mut b)
            .unwrap()
            .is_equal()
    );
}

#[test]
fn only_regular_change_files_are_opened() {
    let dir = tempfile::tempdir().unwrap();
    let kind = |path: &Path| ChangeFile::open(path, u64::MAX).unwrap_err().kind();
    assert_eq!(kind(dir.path()), io::ErrorKind::InvalidData);
    assert_eq!(kind(&dir.path().join("none")), io::ErrorKind::NotFound);
}

// With no writer, opening a FIFO for reading would hang.
#[cfg(unix)]
#[test]
fn a_fifo_is_refused_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let [fifo, link] = ["fifo", "link"].map(|name| dir.path().join(name));
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());
    std::os::unix::fs::symlink(&fifo, &link).unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for path in [fifo, link] {
            let result = ChangeFile::open(path, u64::MAX);
            send.send(result.map(|_| ()).map_err(|e| e.kind())).unwrap();
        }
    });
    for _ in 0..2 {
        let result = receive.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(
            result.expect("open blocked"),
            Err(io::ErrorKind::InvalidData)
        );
    }
}

#[cfg(unix)]
#[test]
fn published_files_are_private_by_default() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let [mut old, mut new] = pair(dir.path(), Domain::new(8).unwrap());
    let path = dir.path().join("changes");
    old.publish_changes(&mut new, &path, 1024).unwrap();
    let mode = fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn change_file_debug_omits_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private-name");
    fs::write(&path, frame(9, &[1, 44], &[1, 0, 171], 1)).unwrap();
    let text = format!("{:?}", ChangeFile::open(&path, u64::MAX).unwrap());
    assert!(text.contains("payload_bytes: 3"), "{text}");
    assert!(
        !text.contains("171") && !text.contains("private-name"),
        "{text}"
    );
}

type AnyError = Box<dyn std::error::Error>;

// The procedure in the README. Keep the two in step.
fn replay(path: &Path, copy: &Path, expected: Domain, options: Options) -> Result<u64, AnyError> {
    let limit = u64::from(options.max_changes);
    let file = ChangeFile::open(copy, 4096)?;
    if file.domain() != expected {
        return Err("wrong domain".into());
    }
    let records = file.scan_with_limit(limit, |_, _| Ok(()))?;
    replay_checked(path, copy, options, records)
}

fn replay_checked(
    path: &Path,
    copy: &Path,
    options: Options,
    records: u64,
) -> Result<u64, AnyError> {
    let limit = u64::from(options.max_changes);
    let mut db = Store::open_checked(path, options, 1)?;
    let replayed = ChangeFile::open(copy, 4096)?.scan_with_limit(limit, |key, change| match db
        .assign(key, change == Change::Added)
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(io::Error::other("wrong base")),
        Err(e) => Err(io::Error::other(e)),
    })?;
    if replayed != records {
        return Err("change file was modified".into());
    }
    Ok(db.sync()?)
}

#[test]
fn replay_commits_all_changes_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let domain = Domain::new(8).unwrap();
    let [mut old, mut new] = pair(dir.path(), domain);
    for key in [1, 2, 3] {
        old.assign(&[key], true).unwrap();
    }
    for key in [3, 4, 5] {
        new.assign(&[key], true).unwrap();
    }
    old.sync().unwrap();
    new.sync().unwrap();
    let good = dir.path().join("changes");
    old.publish_changes(&mut new, &good, 4096).unwrap();
    drop((old, new));
    let bad = dir.path().join("damaged");
    let mut bytes = fs::read(&good).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&bad, bytes).unwrap();
    let [base, other] = ["old", "new"].map(|name| dir.path().join(name));
    let keys = |path: &Path| {
        let mut keys = Vec::new();
        let mut db = Store::open_checked(path, Options::default(), 1).unwrap();
        db.scan(|k| keys.push(k[0])).unwrap();
        (db.generation().unwrap(), keys)
    };
    let run = |path: &Path, copy: &Path, max_changes| {
        let options = Options {
            max_changes,
            ..Options::default()
        };
        replay(path, copy, domain, options)
    };
    // Preflight refuses damage and too small a transaction.
    assert!(run(&base, &bad, 4).is_err());
    assert!(run(&base, &good, 3).is_err());
    // Damage after preflight is found only once every event was delivered.
    assert!(replay_checked(&base, &bad, Options::default(), 4).is_err());
    // This store already has the changes, so it is the wrong base.
    assert!(run(&other, &good, 4).is_err());
    assert_eq!(keys(&base), (1, vec![1, 2, 3]));
    assert_eq!(keys(&other), (1, vec![3, 4, 5]));
    assert_eq!(run(&base, &good, 4).unwrap(), 2);
    assert_eq!(keys(&base), (2, vec![3, 4, 5]));
}
