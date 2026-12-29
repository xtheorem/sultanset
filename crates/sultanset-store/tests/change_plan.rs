#![cfg(feature = "change-files")]

use std::{fs, io, path::Path};
use sultanset::Domain;
use sultanset_store::{
    ChangeFile,
    ChangeFormat::{self, *},
    Error, Options, ScanError, Store,
};

const FORMATS: [ChangeFormat; 4] = [Sdc2, Sdc3, Sdc4, Sdc5];

fn stores(dir: &Path, domain: Domain) -> [Store; 2] {
    ["old", "new"].map(|name| Store::create(dir.join(name), domain, Options::default()).unwrap())
}

fn check_files(old: &mut Store, new: &mut Store, events: u128, sizes: [u128; 4]) {
    let dir = tempfile::tempdir().unwrap();
    let plan = old.plan_changes(new).unwrap();
    assert_eq!(plan.event_count(), events);
    assert_eq!(FORMATS.map(|f| plan.bytes(f)), sizes);
    let reversed = new.plan_changes(old).unwrap();
    assert_eq!(FORMATS.map(|f| reversed.bytes(f)), sizes);
    assert_eq!(
        plan.comparison().left_only_count(),
        reversed.comparison().right_only_count()
    );
    for format in FORMATS {
        let cap = plan.publication_bytes(format).unwrap();
        let path = dir.path().join(format!("{format:?}"));
        let mut write = |limit| match format {
            Sdc2 => old.publish_changes(new, &path, limit),
            Sdc3 => old.publish_compact_changes(new, &path, limit),
            Sdc4 => old.publish_directional_changes(new, &path, limit),
            Sdc5 => old.publish_packed_changes(new, &path, limit),
            _ => unreachable!(),
        };
        assert!(
            matches!(write(cap-1), Err(ScanError::Consumer(e)) if e.kind() == io::ErrorKind::FileTooLarge)
        );
        assert!(!path.exists());
        write(cap).unwrap();
        assert_eq!(path.metadata().unwrap().len(), cap);
        let file = match format {
            Sdc2 => ChangeFile::open(&path, cap),
            Sdc3 => ChangeFile::open_compact(&path, cap),
            Sdc4 => ChangeFile::open_directional(&path, cap),
            Sdc5 => ChangeFile::open_packed(&path, cap),
            _ => unreachable!(),
        }
        .unwrap();
        assert_eq!(u128::from(file.scan(|_, _| Ok(())).unwrap()), events);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
    assert_eq!(
        (old.generation().unwrap(), new.generation().unwrap()),
        (0, 0)
    );
}

#[test]
fn empty_clipped_and_narrow_files() {
    for (width, length, header) in [
        (1, 0, 20),
        (8, 256, 21),
        (9, 257, 21),
        (17, 8193, 21),
        (1024, 1, 20),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let [mut old, mut new] = stores(dir.path(), Domain::with_len(width, length).unwrap());
        check_files(&mut old, &mut new, 0, [header; 4]);
        if length >= 2 {
            let k = width.div_ceil(8);
            old.assign(&[0; 3][..k], true).unwrap();
            new.assign(&[0, 0, 1][3 - k..], true).unwrap();
            let k = k as u128;
            check_files(
                &mut old,
                &mut new,
                2,
                [2 * (k + 1), k + 6, k + 6, k + 5].map(|n| header + n),
            );
        }
    }
}

#[test]
fn every_pair_of_four_element_sets() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = stores(dir.path(), Domain::new(2).unwrap());
    for x in 0u8..16 {
        for y in 0u8..16 {
            for bit in 0..4 {
                a.assign(&[bit], x & (1 << bit) != 0).unwrap();
                b.assign(&[bit], y & (1 << bit) != 0).unwrap();
            }
            let p = a.plan_changes(&mut b).unwrap();
            let d = u128::from((x ^ y).count_ones());
            assert_eq!(p.event_count(), d);
            assert_eq!(
                p.comparison().intersection_count(),
                u64::from((x & y).count_ones()).into()
            );
            let grouped = if d == 0 { 0 } else { 3 + 2 * d };
            let packed = if d < 2 { 2 * d } else { 2 + 2 * d };
            assert_eq!(
                FORMATS.map(|f| p.bytes(f)),
                [2 * d, grouped, grouped, packed].map(|n| 20 + n)
            );
        }
    }
}

#[test]
fn wide_shared_and_disjoint_blocks_at_payload_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = stores(dir.path(), Domain::new(1024).unwrap());
    let key = |block: u32, slot: u32| {
        let mut key = [255; 128];
        key[124..].copy_from_slice(&((block << 12) | slot).to_be_bytes());
        key
    };
    // Unchanged members in both stores, pure removals, pure additions,
    // mixed directions, an unchanged block, and a disjoint singleton.
    for (index, (removed, added)) in [(255, 0), (0, 256), (511, 0), (256, 256), (0, 0)]
        .into_iter()
        .enumerate()
    {
        let k = |slot| key(index as u32, slot);
        for store in [&mut a, &mut b] {
            store.assign(&k(4095), true).unwrap();
        }
        for i in 0..removed {
            a.assign(&k(i), true).unwrap();
        }
        for i in removed..removed + added {
            b.assign(&k(i), true).unwrap();
        }
    }
    b.assign(&[255; 128], true).unwrap();
    #[cfg(feature = "metrics")]
    {
        let before = (a.block_reads(), b.block_reads());
        let p = a.plan_changes(&mut b).unwrap();
        assert_eq!(p.comparison().intersection_count(), 5.into());
        assert_eq!(
            (a.block_reads() - before.0, b.block_reads() - before.1),
            (5, 6)
        );
    }
    let directional = 510 + 512 + 512 + 1024;
    check_files(
        &mut a,
        &mut b,
        1535,
        [
            148 + 129 * 1535,
            148 + 5 * 130 + 510 + 512 + 1022 + 1024 + 2,
            148 + 5 * 130 + directional + 2,
            148 + 5 * 129 + directional,
        ],
    );
}

#[test]
fn an_uncommitted_edit_invalidates_a_budget_even_at_the_same_generation() {
    let dir = tempfile::tempdir().unwrap();
    let [mut a, mut b] = stores(dir.path(), Domain::new(16).unwrap());
    let path = dir.path().join("result");
    b.assign(&[0, 1], true).unwrap();
    let plan = a.plan_changes(&mut b).unwrap();
    let cap = plan.publication_bytes(Sdc5).unwrap();
    b.assign(&[0, 2], true).unwrap();
    assert!(
        matches!(a.publish_packed_changes(&mut b,&path,cap),Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge)
    );
    assert!(!path.exists());
    assert_eq!(b.generation().unwrap(), 0);
    assert_eq!(plan.event_count(), 1);
    assert_eq!(a.plan_changes(&mut b).unwrap().event_count(), 2);
    let mut other = Store::create(
        dir.path().join("other"),
        Domain::with_len(16, 3).unwrap(),
        Options::default(),
    )
    .unwrap();
    assert!(matches!(
        b.plan_changes(&mut other),
        Err(Error::Key(sultanset::Error::WrongDomain))
    ));
    assert_eq!(b.sync().unwrap(), 1);
}
