#![cfg(feature = "change-files")]

use std::{fs, io, path::Path};
use sultanset::Domain;
use sultanset_store::{Change, ChangeFile, Options, ScanError, Store};

fn pair(dir: &Path, domain: Domain) -> [Store; 2] {
    ["old", "new"].map(|name| Store::create(dir.join(name), domain, Options::default()).unwrap())
}

// Include valid outer integrity fields even for malformed block tests.
fn frame(width: usize, length: u64, body: &[u8], events: u64) -> Vec<u8> {
    let mut bytes = b"SDC5".to_vec();
    bytes.extend((width as u16).to_be_bytes());
    let n = (64 - length.leading_zeros()).max(1).div_ceil(8) as usize;
    bytes.push(n as u8);
    bytes.extend(&length.to_be_bytes()[8 - n..]);
    bytes.extend(body);
    bytes.extend(events.to_be_bytes());
    bytes.extend(crc32fast::hash(&bytes).to_be_bytes());
    bytes
}

#[test]
fn exact_bytes_at_clipped_boundary_and_matching_reader_only() {
    let dir = tempfile::tempdir().unwrap();
    let [mut old, mut new] = pair(dir.path(), Domain::with_len(14, 8193).unwrap());
    let path = dir.path().join("packed");
    for key in [4095u16, 4096, 4110] {
        old.assign(&key.to_be_bytes(), true).unwrap();
    }
    for key in [4110u16, 8191, 8192] {
        new.assign(&key.to_be_bytes(), true).unwrap();
    }
    // The middle field is prefix 4096 plus d-1. Slot 14 is unchanged.
    let expected = frame(
        14,
        8193,
        &[0, 15, 255, 2, 16, 1, 0, 0, 31, 255, 1, 32, 0],
        4,
    );
    let cap = expected.len() as u64;
    old.publish_packed_changes(&mut new, &path, cap).unwrap();
    assert_eq!(fs::read(&path).unwrap(), expected);
    assert!(ChangeFile::open(&path, cap).is_err());
    assert!(ChangeFile::open_compact(&path, cap).is_err());
    assert!(ChangeFile::open_directional(&path, cap).is_err());
    assert!(ChangeFile::open_v1(&path, cap).is_err());
    assert!(
        matches!(ChangeFile::open_packed(&path,cap-1),Err(e) if e.kind()==io::ErrorKind::FileTooLarge)
    );
    let open = || ChangeFile::open_packed(&path, cap).unwrap();
    assert_eq!(
        open()
            .verify(&mut old, &mut new)
            .unwrap()
            .intersection_count(),
        1.into()
    );
    assert!(matches!(
        open().verify(&mut new, &mut old),
        Err(ScanError::Consumer(_))
    ));
    let mut got = Vec::new();
    assert_eq!(
        open()
            .scan(|key, c| {
                got.push((u16::from_be_bytes(key.try_into().unwrap()), c));
                Ok(())
            })
            .unwrap(),
        4
    );
    assert_eq!(
        got,
        [
            (4095, Change::Removed),
            (4096, Change::Removed),
            (8191, Change::Added),
            (8192, Change::Added)
        ]
    );
    let other = dir.path().join("sdc4");
    old.publish_directional_changes(&mut new, &other, u64::MAX)
        .unwrap();
    assert!(ChangeFile::open_packed(&other, u64::MAX).is_err());
    assert_eq!(
        (old.generation().unwrap(), new.generation().unwrap()),
        (0, 0)
    );
    let read = |data: &[u8]| {
        fs::write(&path, data)?;
        ChangeFile::open_packed(&path, u64::MAX)?.scan(|_, _| Ok(()))
    };
    for end in 0..expected.len() {
        assert!(read(&expected[..end]).is_err());
    }
    for bit in 0..8 * expected.len() {
        let mut bad = expected.clone();
        bad[bit / 8] ^= 1 << (bit % 8);
        assert!(read(&bad).is_err(), "bit {bit}");
    }
    assert!(read(&[expected.as_slice(), &[1]].concat()).is_err());
}

#[test]
fn reject_split_blocks_padding_counts_and_noncanonical_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    let reject = |bytes: Vec<u8>, allowed: usize| {
        fs::write(&path, bytes).unwrap();
        let mut seen = 0;
        let result = ChangeFile::open_packed(&path, u64::MAX).and_then(|file| {
            file.scan(|_, _| {
                seen += 1;
                Ok(())
            })
        });
        assert!(result.is_err());
        assert_eq!(seen, allowed);
    };
    // These first three splits are sorted even at the event level.
    reject(frame(16, 65536, &[0, 0, 2, 1, 0, 3], 2), 1);
    reject(frame(16, 65536, &[1, 0, 0, 2, 0, 1, 0, 2, 0, 4], 3), 1);
    reject(frame(16, 65536, &[2, 0, 1, 0, 0, 0, 2, 0, 0, 3], 3), 2);
    reject(frame(8, 256, &[0, 0, 1, 255], 2), 1);
    reject(frame(16, 65536, &[1, 16, 0, 1, 15, 255], 2), 1);
    reject(frame(16, 65536, &[2, 0, 0, 0, 1], 1), 0);
    reject(frame(16, 65536, &[2, 0, 1, 0, 1, 0, 0], 2), 0);
    reject(frame(16, 65536, &[2, 0, 1, 0, 1, 32, 0], 2), 0);
    reject(frame(16, 65536, &[2, 0, 1, 0, 1], 2), 0);
    reject(frame(13, 8192, &[0, 32, 0], 1), 0);
    reject(frame(13, 8192, &[2, 32, 1, 0, 0, 0, 2], 2), 0);
    reject(frame(13, 4097, &[2, 16, 1, 0, 0, 0, 2], 2), 0);
    reject(frame(9, 512, &[2, 0, 1, 0, 1, 4, 0], 2), 0);
    reject(frame(8, 256, &[2, 1, 0, 1, 2, 0], 2), 0);
    reject(frame(8, 255, &[0, 255], 1), 0);
    reject(frame(8, 256, &[0, 0], 2), 1);
    for tag in 6..=255 {
        reject(frame(8, 256, &[tag, 1, 0, 0, 0, 2], 2), 0);
    }
    let mut redundant = vec![2, 255];
    redundant.extend((0..256u16).flat_map(|i| (2 * i).to_be_bytes()));
    reject(frame(8, 256, &redundant, 256), 0);
    let mut maps = vec![5, 1, 255];
    maps.extend([255; 64]);
    maps.resize(1027, 0);
    reject(frame(12, 4096, &maps, 512), 0);
    maps[515] = 1;
    reject(frame(12, 4096, &maps, 512), 0);
}

#[test]
fn narrow_domains_and_full_counts() {
    for (width, n) in [
        (1, 0),
        (1, 1),
        (1, 2),
        (8, 255),
        (8, 256),
        (9, 512),
        (12, 4096),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let d = Domain::new(width).unwrap();
        let [mut old, mut new] = pair(dir.path(), d);
        let path = dir.path().join("packed");
        for i in 0..n {
            new.assign(&(i as u16).to_be_bytes()[2 - d.byte_len()..], true)
                .unwrap();
        }
        let body = match n {
            0 => 0,
            1 => 1 + d.byte_len(),
            _ => 1 + d.byte_len() + (2 * n).min(512),
        };
        let cap = (19 + d.length().to_be_bytes().len() + body) as u64;
        old.publish_packed_changes(&mut new, &path, cap).unwrap();
        assert_eq!(path.metadata().unwrap().len(), cap);
        let open = || ChangeFile::open_packed(&path, cap).unwrap();
        open().verify(&mut old, &mut new).unwrap();
        let mut seen = 0u16;
        open()
            .scan(|key, c| {
                assert_eq!(c, Change::Added);
                assert_eq!(key, &seen.to_be_bytes()[2 - d.byte_len()..]);
                seen += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(seen as usize, n);
    }
}

#[test]
fn wide_singletons_cross_buffers_and_match_flat_record_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(dir.path(), Domain::new(1024).unwrap());
    for i in 0..600u32 {
        let mut key = [255; 128];
        key[124..].copy_from_slice(&((i << 12) | 4095).to_be_bytes());
        let store = if i % 2 == 0 { &mut a } else { &mut b };
        store.assign(&key, true).unwrap();
    }
    let path = out.path().join("packed");
    let cap = 148 + 600 * 129;
    assert!(matches!(a.publish_packed_changes(&mut b,&path,cap-1),
        Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge));
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    a.publish_packed_changes(&mut b, &path, cap).unwrap();
    assert!(matches!(b.publish_packed_changes(&mut a,&path,cap),
        Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::AlreadyExists));
    let flat = out.path().join("flat");
    a.publish_changes(&mut b, &flat, cap).unwrap();
    let packed = fs::read(&path).unwrap();
    assert_eq!(packed.len() as u64, cap);
    assert_eq!(
        packed[4..packed.len() - 4],
        fs::read(&flat).unwrap()[4..packed.len() - 4]
    );
    let open = || ChangeFile::open_packed(&path, cap).unwrap();
    open().verify(&mut a, &mut b).unwrap();
    let mut calls = 0;
    let err = open()
        .scan(|_, _| {
            calls += 1;
            Err(io::Error::other("cancel"))
        })
        .unwrap_err();
    assert_eq!(err.to_string(), "cancel");
    assert_eq!(calls, 1);
    assert_eq!(open().scan(|_, _| Ok(())).unwrap(), 600);
}

#[test]
fn event_budget_ignores_forged_totals_and_requires_a_valid_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packed");
    let mut body = vec![4, 15, 255];
    body.extend([255; 512]);
    let scan = |bytes: Vec<u8>, limit| {
        fs::write(&path, bytes).unwrap();
        let mut calls = 0;
        let error = ChangeFile::open_packed(&path, 600)
            .unwrap()
            .scan_with_limit(limit, |_, _| {
                calls += 1;
                Ok(())
            })
            .unwrap_err();
        (error.kind(), calls)
    };
    // Recompute the CRC with a false event count. The frame itself
    // determines admission, even if the trailer claims an empty stream.
    let forged = frame(12, 4096, &body, 0);
    assert_eq!(scan(forged.clone(), 4095), (io::ErrorKind::FileTooLarge, 0));
    assert_eq!(scan(forged, 4096), (io::ErrorKind::InvalidData, 4096));
    let mut bad = frame(12, 4096, &body, 4096);
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(scan(bad, 4096), (io::ErrorKind::InvalidData, 4096));
    // Under-report in the frame as well. Population validation must
    // precede callbacks even when the claimed count fits the budget.
    body[2] -= 1;
    assert_eq!(
        scan(frame(12, 4096, &body, 4095), 4095),
        (io::ErrorKind::InvalidData, 0)
    );
}
