#![cfg(feature = "change-files")]

use std::{fs, io, path::Path};
use sultanset::Domain;
use sultanset_store::{
    ChangeFile,
    ChangeFormat::{self, Sdc2, Sdc5},
    Error, Options, ScanError, Store,
};

fn stores(dir: &Path, d: Domain) -> [Store; 2] {
    ["left", "right"].map(|name| Store::create(dir.join(name), d, Options::default()).unwrap())
}

// Publish before planning or invoking either control so pending edits are included.
fn check(old: &mut Store, new: &mut Store, expected: ChangeFormat, cap: u64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smallest");
    let (format, counts) = old.publish_smallest_changes(new, &path, cap).unwrap();
    assert_eq!(format, expected);
    let bytes = fs::read(&path).unwrap();
    assert_eq!(bytes.len() as u64, cap);
    let plan = old.plan_changes(new).unwrap();
    assert_eq!(plan.bytes(Sdc2).min(plan.bytes(Sdc5)), u128::from(cap));
    assert_eq!(counts.left_count(), plan.comparison().left_count());
    assert_eq!(counts.right_count(), plan.comparison().right_count());
    assert_eq!(
        counts.intersection_count(),
        plan.comparison().intersection_count()
    );
    let flat = dir.path().join("flat");
    let packed = dir.path().join("packed");
    old.publish_changes(new, &flat, u64::MAX).unwrap();
    old.publish_packed_changes(new, &packed, u64::MAX).unwrap();
    let a = fs::read(flat).unwrap();
    let b = fs::read(packed).unwrap();
    assert_eq!(bytes.len(), a.len().min(b.len()));
    let file = if format == Sdc2 {
        assert_eq!(bytes, a);
        ChangeFile::open(&path, cap)
    } else {
        assert_eq!(bytes, b);
        ChangeFile::open_packed(&path, cap)
    }
    .unwrap();
    file.verify(old, new).unwrap();

    let refusal = dir.path().join("short");
    #[cfg(feature = "metrics")]
    let before = Store::change_files_staged();
    for limit in [0, cap - 1] {
        assert!(matches!(old.publish_smallest_changes(new, &refusal,limit),
            Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge));
    }
    #[cfg(feature = "metrics")]
    assert_eq!(Store::change_files_staged(), before);
    fs::write(&path, b"keep").unwrap();
    assert!(matches!(old.publish_smallest_changes(new,&path,u64::MAX),
        Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::AlreadyExists));
    assert_eq!(fs::read(path).unwrap(), b"keep");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    assert_eq!(
        (old.generation().unwrap(), new.generation().unwrap()),
        (0, 0)
    );
}

#[test]
fn clipped_lengths_and_ties_across_widths() {
    for (w, n, base) in [
        (1, 2, 20),
        (8, 256, 21),
        (9, 257, 21),
        (16, 257, 21),
        (17, 257, 21),
        (1024, 257, 21),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = stores(dir.path(), Domain::with_len(w, n).unwrap());
        let tie = if w <= 8 { Sdc2 } else { Sdc5 };
        check(&mut a, &mut b, tie, base);
        let k = w.div_ceil(8);
        let mut key = vec![0; k];
        a.assign(&key, true).unwrap();
        check(&mut a, &mut b, tie, base + k as u64 + 1);
        let last = (n - 1u64).to_be_bytes();
        let len = k.min(last.len());
        key[k - len..].copy_from_slice(&last[last.len() - len..]);
        b.assign(&key, true).unwrap();
        let winner = if w <= 16 { Sdc2 } else { Sdc5 };
        check(&mut a, &mut b, winner, base + (2 * k + 2).min(k + 5) as u64);
    }
}

#[test]
fn final_block_decides_after_fifteen_tied_triples() {
    for (last, winner, bytes) in [(2, Sdc2, 163), (3, Sdc5, 166), (4, Sdc5, 168)] {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = stores(dir.path(), Domain::new(16).unwrap());
        for block in 0..16u16 {
            let base = block << 12;
            a.assign(&base.to_be_bytes(), true).unwrap();
            for i in 1..if block == 15 { last } else { 3 } {
                b.assign(&(base + i).to_be_bytes(), true).unwrap();
            }
        }
        check(&mut a, &mut b, winner, bytes);
    }
}

#[test]
fn a_prefix_can_favor_either_format_before_the_winner_changes() {
    // A pair costs one more packed, a quartet one less. Keep shared keys
    // in singleton blocks so unchanged slots cannot count as events.
    for (counts, winner, body) in [
        ([2, 4, 4], Sdc5, 29),
        ([4, 2, 2], Sdc2, 24),
        ([2, 1, 1], Sdc2, 12),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = stores(dir.path(), Domain::new(16).unwrap());
        for (block, count) in counts.into_iter().enumerate() {
            let base = (block as u16) << 12;
            for s in [&mut a, &mut b] {
                s.assign(&(base + 10).to_be_bytes(), true).unwrap();
            }
            for i in 0..count {
                b.assign(&(base + i).to_be_bytes(), true).unwrap();
            }
        }
        check(&mut a, &mut b, winner, 22 + body);
    }
}

#[test]
fn maximum_packed_body_and_early_commit() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = stores(dir.path(), Domain::new(16).unwrap());
    for block in 0..16u16 {
        for i in 0..512 {
            let s = if i % 2 == 0 { &mut a } else { &mut b };
            s.assign(&((block << 12) + i).to_be_bytes(), true).unwrap();
        }
    }
    check(&mut a, &mut b, Sdc5, 22 + 16 * 1027);
}

#[test]
fn domain_mismatch_never_publishes() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, _] = stores(dir.path(), Domain::new(16).unwrap());
    let mut b = Store::create(
        dir.path().join("other"),
        Domain::with_len(16, 65535u64).unwrap(),
        Options::default(),
    )
    .unwrap();
    let path = dir.path().join("file");
    assert!(matches!(
        a.publish_smallest_changes(&mut b, &path, u64::MAX),
        Err(ScanError::Store(Error::Key(sultanset::Error::WrongDomain)))
    ));
    assert!(!path.exists());
}
