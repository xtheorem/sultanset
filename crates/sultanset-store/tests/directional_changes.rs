#![cfg(feature = "change-files")]

use std::{fs, io, path::Path};
use sultanset::Domain;
use sultanset_store::{Change, ChangeFile, Options, ScanError, Store};

fn pair(dir: &Path, domain: Domain) -> [Store; 2] {
    ["old", "new"].map(|name| Store::create(dir.join(name), domain, Options::default()).unwrap())
}

// Recompute integrity fields so malformed payloads must fail structural checks.
fn frame(width: u16, length: u16, groups: &[u8], count: u64) -> Vec<u8> {
    let mut data = b"SDC4".to_vec();
    data.extend(width.to_be_bytes());
    if length < 256 {
        data.extend([1, length as u8]);
    } else {
        data.push(2);
        data.extend(length.to_be_bytes());
    }
    data.extend(groups);
    data.extend(count.to_be_bytes());
    data.extend(crc32fast::hash(&data).to_be_bytes());
    data
}

fn group(descriptor: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend(descriptor.to_be_bytes());
    out.extend(payload);
    out
}

#[test]
fn reject_redundant_modes_reserved_bits_and_impossible_populations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("changes");
    let mut map = [0; 512];
    map[..32].fill(255);
    let reject = |bytes: Vec<u8>| {
        fs::write(&path, bytes).unwrap();
        let scan = ChangeFile::open_directional(&path, u64::MAX)
            .unwrap()
            .scan(|_, _| panic!("invalid block emitted an event"));
        assert!(scan.is_err());
    };
    for mode in 4..16 {
        reject(frame(12, 4096, &group(mode << 12, &[0, 1]), 1));
    }
    for mode in [1, 2] {
        let mut short = map;
        short[31] = 127;
        reject(frame(12, 4096, &group(mode << 12 | 254, &short), 255));
        reject(frame(12, 4096, &group(mode << 12 | 256, &map), 257));
        reject(frame(12, 255, &group(mode << 12 | 255, &map), 256));
        reject(frame(12, 4096, &group(mode << 12 | 255, &map[..511]), 256));
        // Sorted and in bounds, but a pure group at the tie must use a map.
        let tags: Vec<_> = (0..256u16)
            .flat_map(|i| (2 * i + mode - 1).to_be_bytes())
            .collect();
        reject(frame(12, 4096, &group(255, &tags), 256));
    }
    let mut dual = [0; 1024];
    dual[..64].fill(255);
    reject(frame(12, 4096, &group(0x31ff, &dual), 512));
    dual.rotate_left(512);
    reject(frame(12, 4096, &group(0x31ff, &dual), 512));
    dual[0] = 1;
    reject(frame(12, 4096, &group(0x31ff, &dual), 512)); // overlap, union count still 512
    dual[0] = 0;
    dual[512] = 254;
    dual[64] = 1;
    dual[575] = 127;
    reject(frame(12, 4096, &group(0x31fe, &dual), 511));
    let tags: Vec<_> = (0..512u16)
        .flat_map(|i| (2 * i + (i % 2)).to_be_bytes())
        .collect();
    reject(frame(12, 4096, &group(511, &tags), 512));
    reject(frame(12, 4096, &group(1, &[0, 0, 0, 1]), 2));
}

#[test]
fn one_byte_universe_tie_direction_and_late_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("changes");
    let [mut old, mut new] = pair(dir.path(), Domain::new(8).unwrap());
    for n in 0..=255 {
        new.assign(&[n], true).unwrap();
    }
    let mut body = vec![0, 0x20, 255];
    body.extend([255; 32]);
    body.resize(515, 0);
    let good = frame(8, 256, &body, 256);
    let cap = good.len() as u64;
    new.publish_directional_changes(&mut old, dir.path().join("reverse"), cap)
        .unwrap();
    old.publish_directional_changes(&mut new, &path, cap)
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), good);
    assert!(ChangeFile::open_compact(&path, cap).is_err());
    assert!(ChangeFile::open(&path, cap).is_err());
    assert!(
        matches!(ChangeFile::open_directional(&path,cap-1),Err(e) if e.kind()==io::ErrorKind::FileTooLarge)
    );
    let open = || ChangeFile::open_directional(&path, u64::MAX).unwrap();
    open().verify(&mut old, &mut new).unwrap();
    body[1] = 0x10;
    let reversed = frame(8, 256, &body, 256);
    assert_eq!(fs::read(dir.path().join("reverse")).unwrap(), reversed);
    fs::write(&path, reversed).unwrap();
    assert!(matches!(
        open().verify(&mut old, &mut new),
        Err(ScanError::Consumer(_))
    ));
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    fs::write(&path, bad).unwrap();
    let mut seen = 0;
    assert!(
        open()
            .scan(|_, _| {
                seen += 1;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(seen, 256);
    assert!(matches!(
        open().verify(&mut old, &mut new),
        Err(ScanError::Consumer(_))
    ));
    fs::write(&path, frame(8, 256, &body, 255)).unwrap();
    assert!(open().scan(|_, _| Ok(())).is_err());
    fs::write(&path, [good.as_slice(), &[0]].concat()).unwrap();
    assert!(open().scan(|_, _| Ok(())).is_err());
    assert_eq!(old.generation().unwrap(), 0);
    assert_eq!(new.generation().unwrap(), 0);
}

#[test]
fn multiple_buffers_alternating_maps_and_shared_members() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let path = out.path().join("changes");
    let [mut old, mut new] = pair(dir.path(), Domain::new(1024).unwrap());
    let mut expected = Vec::new();
    for i in 0..104u32 {
        let mut key = [255; 128];
        key[124..].copy_from_slice(&(i << 12).to_be_bytes());
        old.assign(&key, true).unwrap();
        new.assign(&key, true).unwrap();
        for slot in 3584..4096 {
            key[124..].copy_from_slice(&((i << 12) | slot).to_be_bytes());
            if i % 2 == 0 {
                new.assign(&key, true).unwrap();
                expected.push((key, Change::Added));
            } else {
                old.assign(&key, true).unwrap();
                expected.push((key, Change::Removed));
            }
        }
    }
    let size = 148 + 104 * (128 + 2 + 512);
    assert!(
        matches!(old.publish_directional_changes(&mut new,&path,size-1),
        Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge)
    );
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    old.publish_directional_changes(&mut new, &path, size)
        .unwrap();
    assert!(
        matches!(new.publish_directional_changes(&mut old,&path,size),
        Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::AlreadyExists)
    );
    assert_eq!(path.metadata().unwrap().len(), size);
    let open = || ChangeFile::open_directional(&path, size).unwrap();
    let mut changes = expected.iter();
    open()
        .scan(|k, c| {
            let (want, dir) = changes.next().unwrap();
            assert_eq!((k, c), (&want[..], *dir));
            Ok(())
        })
        .unwrap();
    assert_eq!(changes.next(), None);
    assert_eq!(
        open()
            .verify(&mut old, &mut new)
            .unwrap()
            .intersection_count(),
        104.into()
    );
    let mut visits = 0;
    assert_eq!(
        open()
            .scan(|_, _| {
                visits += 1;
                Err(io::Error::other("stop"))
            })
            .unwrap_err()
            .to_string(),
        "stop"
    );
    assert_eq!(visits, 1);
}

#[test]
fn empty_domain_and_version_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("changes");
    let [mut a, mut b] = pair(dir.path(), Domain::with_len(1, 0).unwrap());
    a.publish_directional_changes(&mut b, &path, 20).unwrap();
    assert_eq!(fs::read(&path).unwrap(), frame(1, 0, &[], 0));
    assert!(
        ChangeFile::open_directional(&path, 20)
            .unwrap()
            .verify(&mut a, &mut b)
            .unwrap()
            .is_equal()
    );
    let other = dir.path().join("compact");
    a.publish_compact_changes(&mut b, &other, 20).unwrap();
    assert!(ChangeFile::open_directional(other, 20).is_err());
}
