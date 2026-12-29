#![cfg(feature = "change-files")]

use std::{fs, io, path::Path};
use sultanset::Domain;
use sultanset_store::{Change, ChangeFile, Options, ScanError, Store};

fn pair(dir: &Path, domain: Domain) -> [Store; 2] {
    ["old", "new"].map(|name| Store::create(dir.join(name), domain, Options::default()).unwrap())
}

#[test]
fn mixed_blocks_exact_budget_and_live_agreement() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let path = out.path().join("changes");
    let [mut old, mut new] = pair(dir.path(), Domain::new(1024).unwrap());
    let mut size = 148;
    let mut expected = Vec::new();
    for (block, n) in [511, 512, 513, 4096, 1].into_iter().enumerate() {
        size += 130 + 2 * n.min(512) as u64;
        for i in 0..n {
            let slot = 4096 - n + i;
            let mut key = [255; 128];
            key[126..].copy_from_slice(&(((block + 11) * 4096 + slot) as u16).to_be_bytes());
            let change = if i % 2 == 0 {
                old.assign(&key, true).unwrap();
                Change::Removed
            } else {
                new.assign(&key, true).unwrap();
                Change::Added
            };
            expected.push((key, change));
        }
    }
    for limit in [0, 148, size - 1] {
        assert!(matches!(old.publish_compact_changes(&mut new,&path,limit),
            Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge));
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }
    old.publish_compact_changes(&mut new, &path, size).unwrap();
    assert_eq!(path.metadata().unwrap().len(), size);
    assert!(matches!(new.publish_compact_changes(&mut old,&path,size),
        Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::AlreadyExists));
    assert!(ChangeFile::open(&path, size).is_err());
    assert!(ChangeFile::open_v1(&path, size).is_err());
    assert!(
        matches!(ChangeFile::open_compact(&path,size-1),Err(e) if e.kind()==io::ErrorKind::FileTooLarge)
    );
    let open = || ChangeFile::open_compact(&path, size).unwrap();
    let mut events = expected.iter();
    let n = open()
        .scan(|k, c| {
            let (want, direction) = events.next().unwrap();
            assert_eq!((k, c), (&want[..], *direction));
            Ok(())
        })
        .unwrap();
    assert_eq!(events.next(), None);
    assert_eq!(n, expected.len() as u64);
    open().verify(&mut old, &mut new).unwrap();
    assert!(matches!(
        open().verify(&mut new, &mut old),
        Err(ScanError::Consumer(_))
    ));
    old.assign(&[255; 128], false).unwrap();
    assert!(matches!(
        open().verify(&mut old, &mut new),
        Err(ScanError::Consumer(_))
    ));
    assert_eq!(
        (old.generation().unwrap(), new.generation().unwrap()),
        (0, 0)
    );
}

fn frame(width: u16, length: u16, payload: &[u8], count: u64) -> Vec<u8> {
    let mut data = b"SDC3".to_vec();
    data.extend(width.to_be_bytes());
    if length < 256 {
        data.extend([1, length as u8]);
    } else {
        data.push(2);
        data.extend(length.to_be_bytes());
    }
    data.extend(payload);
    data.extend(count.to_be_bytes());
    data.extend(crc32fast::hash(&data).to_be_bytes());
    data
}

#[test]
fn malformed_groups_with_recomputed_checksums() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let read = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        ChangeFile::open_compact(&path, u64::MAX)?.scan(|_, _| Ok(()))
    };
    let good = frame(8, 256, &[0, 0, 2, 0, 0, 1, 255], 2);
    assert_eq!(read(&good).unwrap(), 2);
    for end in 0..good.len() {
        assert!(read(&good[..end]).is_err());
    }
    for bit in 0..good.len() * 8 {
        let mut damaged = good.clone();
        damaged[bit / 8] ^= 1 << (bit % 8);
        assert!(read(&damaged).is_err(), "bit {bit}");
    }
    for payload in [
        &[0, 0, 0][..],
        &[0, 16, 1],
        &[0, 0, 1, 2, 0],
        &[0, 0, 1, 32, 0],
        &[0, 0, 2, 0, 1, 0, 0],
        &[0, 0, 2, 0, 2, 0, 1],
        &[1, 0, 1, 0, 0],
        &[0, 0, 1, 0, 0, 0, 0, 1, 0, 2],
        &[0, 0, 1, 0, 0, 1],
        &[0, 0, 2, 0, 1, 0],
    ] {
        let n = if payload.len() >= 7 { 2 } else { 1 };
        assert!(read(&frame(8, 256, payload, n)).is_err(), "{payload:?}");
    }
    assert!(read(&frame(16, 8192, &[16, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0], 2)).is_err());
    assert!(read(&frame(9, 300, &[0, 0, 0, 1, 2, 89], 1)).is_err());
    assert!(read(&frame(8, 256, &good[9..16], 1)).is_err());
    let mut maps = vec![0; 1028];
    maps[2] = 2;
    maps[4..68].fill(255);
    assert_eq!(read(&frame(12, 512, &maps, 512)).unwrap(), 512);
    assert!(read(&frame(12, 511, &maps, 512)).is_err());
    maps[516] = 1;
    assert!(read(&frame(12, 512, &maps, 512)).is_err());
    maps[516] = 0;
    maps[4] = 254;
    assert!(read(&frame(12, 512, &maps, 512)).is_err());
}

#[test]
fn clipped_domain_provisional_callbacks_and_extra_buffered_event() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let [mut a, mut b] = pair(dir.path(), Domain::with_len(7, 100).unwrap());
    b.assign(&[0], true).unwrap();
    let mut data = frame(7, 100, &[0, 0, 2, 0, 1, 0, 199], 2);
    fs::write(&path, &data).unwrap();
    let open = || ChangeFile::open_compact(&path, 100).unwrap();
    assert!(matches!(
        open().verify(&mut a, &mut b),
        Err(ScanError::Consumer(_))
    ));
    b.assign(&[99], true).unwrap();
    open().verify(&mut a, &mut b).unwrap();
    *data.last_mut().unwrap() ^= 1;
    fs::write(&path, &data).unwrap();
    assert!(matches!(
        open().verify(&mut a, &mut b),
        Err(ScanError::Consumer(_))
    ));
    let mut seen = 0;
    assert!(
        open()
            .scan(|_, _| {
                seen += 1;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(seen, 2);
    assert_eq!(
        open()
            .scan(|_, _| Err(io::Error::other("stop")))
            .unwrap_err()
            .to_string(),
        "stop"
    );
}

#[test]
fn empty_universe() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let [mut a, mut b] = pair(dir.path(), Domain::with_len(1, 0).unwrap());
    a.publish_compact_changes(&mut b, &path, 20).unwrap();
    assert_eq!(fs::read(&path).unwrap(), frame(1, 0, &[], 0));
    assert!(
        ChangeFile::open_compact(path, 20)
            .unwrap()
            .verify(&mut a, &mut b)
            .unwrap()
            .is_equal()
    );
}

#[test]
fn validate_whole_groups_before_first_callback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    let mut maps = vec![0; 1028];
    maps[2] = 2;
    maps[516..580].fill(255);
    for malformed in [
        frame(8, 256, &maps[1..], 512),
        frame(12, 511, &maps, 512),
        frame(12, 512, &maps[..1026], 512),
        frame(9, 512, &[1, 0, 0, 1, 0, 0], 1),
        frame(9, 512, &[16, 0, 0, 1, 0, 0], 1),
        frame(9, 512, &[0, 1, 0, 1, 0, 0], 1),
        frame(8, 256, &[0, 0, 2, 0, 1, 0, 0], 2),
        frame(8, 256, &[0, 0, 2, 0, 0, 2, 0], 2),
    ] {
        fs::write(&path, malformed).unwrap();
        let file = ChangeFile::open_compact(&path, u64::MAX).unwrap();
        assert!(
            file.scan(|_, _| panic!("invalid block exposed an event"))
                .is_err()
        );
    }
    for malformed in [
        frame(8, 0, &[0, 0, 1, 0, 1], 1),
        frame(8, 5, &[0, 0, 1, 0], 1),
    ] {
        fs::write(&path, malformed).unwrap();
        assert!(ChangeFile::open_compact(&path, u64::MAX).is_err());
    }
    let good = frame(12, 512, &maps, 512);
    let read = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        ChangeFile::open_compact(&path, u64::MAX)?.scan(|_, _| Ok(()))
    };
    assert_eq!(read(&good).unwrap(), 512);
    for bit in [0, 7, 8, 63, 64, 511, 512, 4095, 4096, 8191] {
        let mut damaged = good.clone();
        damaged[13 + bit / 8] ^= 1 << (bit % 8);
        assert!(read(&damaged).is_err(), "bitmap bit {bit}");
    }
    for n in 0..good.len() {
        assert!(read(&good[..n]).is_err(), "prefix {n}");
    }
    for suffix in [&[0][..], &[1, 2, 3, 4], &good] {
        assert!(read(&[good.as_slice(), suffix].concat()).is_err());
    }
}

#[test]
fn narrow_and_multibuffer_round_trips() {
    for width in [1, 8, 9, 12, 64, 257, 1024] {
        let d = Domain::new(width).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let [mut a, mut b] = pair(dir.path(), d);
        let blocks = if width < 64 { 1 } else { 65 };
        let n = (1usize << width.min(12)).min(513);
        let keys = (0..blocks).flat_map(|i| {
            (0..n).map(move |slot| {
                let mut key = vec![0; d.byte_len()];
                let v = ((i * 4096 + slot) as u32).to_be_bytes();
                let len = key.len().min(4);
                key[d.byte_len() - len..].copy_from_slice(&v[4 - len..]);
                key
            })
        });
        for key in keys.clone() {
            b.assign(&key, true).unwrap();
        }
        let size = (19
            + d.length().to_be_bytes().len()
            + blocks * (d.byte_len() + 2 + (2 * n).min(1024))) as u64;
        if blocks > 1 {
            assert!(size > 65536);
        }
        assert!(
            matches!(a.publish_compact_changes(&mut b,&path,size-1),Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge)
        );
        a.publish_compact_changes(&mut b, &path, size).unwrap();
        assert_eq!(path.metadata().unwrap().len(), size);
        let open = || ChangeFile::open_compact(&path, size).unwrap();
        let mut expected = keys;
        assert_eq!(
            open()
                .scan(|key, change| {
                    assert_eq!(change, Change::Added);
                    assert_eq!(key, expected.next().unwrap());
                    Ok(())
                })
                .unwrap(),
            (blocks * n) as u64
        );
        assert!(expected.next().is_none());
        open().verify(&mut a, &mut b).unwrap();
    }
}
