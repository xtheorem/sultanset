#![cfg(feature = "snapshots")]

use std::{fs, io::ErrorKind};
use sultanset::{
    AdaptiveSet, Domain, Rule, Set,
    adaptive::{Layout, Options},
    snapshot::{self, Limits, SaveError, SnapshotError},
};

#[test]
fn streaming_matches_memory_across_chunk_boundaries() {
    let path = std::env::temp_dir().join(format!("ssnp-{}-wide", std::process::id()));
    let d = Domain::new(1024).unwrap();
    let mut bytes = Vec::new();
    for i in 0..2048u16 {
        let mut key = [0x45; 128];
        key[..2].copy_from_slice(&i.to_be_bytes());
        key[90] = i as u8;
        key[120..].fill(0);
        bytes.extend(key);
    }
    let limits = Limits::default();
    let set = Set::from_sorted_bytes(d, bytes.clone()).unwrap();
    let expected = snapshot::encode(&set, limits).unwrap();
    assert!(expected.len() > 2 * 65536);
    let exact = Limits {
        max_bytes: expected.len(),
        max_key_bytes: bytes.len(),
        ..limits
    };
    let too_small = Limits {
        max_bytes: expected.len() - 1,
        ..exact
    };
    assert!(matches!(
        snapshot::save_new(&set, &path, too_small),
        Err(SaveError::Snapshot(SnapshotError::Limit))
    ));
    assert!(!path.exists());
    snapshot::save_new(&set, &path, exact).unwrap();
    assert!(matches!(
        snapshot::save_new(&set.complement(), &path, exact),
        Err(SaveError::Io(e)) if e.kind() == ErrorKind::AlreadyExists
    ));
    assert_eq!(fs::read(&path).unwrap(), expected);
    fs::remove_file(&path).unwrap();
    for layout in [Layout::Packed, Layout::MaskedList] {
        let stock = AdaptiveSet::from_sorted_bytes(
            d,
            bytes.clone(),
            Options {
                force: Some(layout),
                ..Default::default()
            },
        )
        .unwrap();
        snapshot::save_adaptive_new(&stock, &path, exact).unwrap();
        let data = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(data, expected);
        assert!(
            snapshot::decode(&data, exact)
                .unwrap()
                .packed_keys()
                .unwrap()
                .eq(bytes.as_chunks::<128>().0)
        );
    }
}

#[test]
fn streaming_combined_rule_with_exceptions() {
    let path = std::env::temp_dir().join(format!("ssnp-{}-combined", std::process::id()));
    let d = Domain::with_len(9, 497).unwrap();
    let mut s = Set::rule(d, Rule::OddParity)
        .unwrap()
        .union(&Set::rule(d, Rule::Bit(6)).unwrap())
        .unwrap()
        .complement();
    s.toggle(&[0, 9]).unwrap();
    let limits = Limits::default();
    snapshot::save_new(&s, &path, limits).unwrap();
    let data = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(data, snapshot::encode(&s, limits).unwrap());
    assert!(
        snapshot::decode(&data, limits)
            .unwrap()
            .members(d.all())
            .unwrap()
            .eq(s.members(d.all()).unwrap())
    );
}
