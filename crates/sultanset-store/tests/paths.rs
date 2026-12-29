//! Names that SQLite or the filesystem would resolve to another file.
//! Each refusal must leave the directory exactly as it was.
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};
use sultanset::Domain;
use sultanset_store::{Error, Options, Store};

const RESERVED: [&str; 6] = ["-wal", "-shm", "-journal", "-WAL", "-Shm", "-JOURNAL"];
#[cfg(windows)]
const ALIASES: &[&str] = &[
    "db\\",
    "db\\.",
    "db. \\",
    "db::$DATA",
    "db:x",
    "db-wal. ",
    "db-wal::$DATA",
];
#[cfg(not(windows))]
const ALIASES: &[&str] = &[];

fn domain() -> Domain {
    Domain::new(16).unwrap()
}

fn files(dir: &Path) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
    dir.read_dir()
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name(), fs::read(e.path()).unwrap()))
        .collect()
}

fn refused<T>(result: Result<T, Error>, kind: ErrorKind) {
    match result {
        Err(Error::Io(e)) => assert_eq!(e.kind(), kind, "{e}"),
        Err(e) => panic!("unexpected error: {e:?}"),
        Ok(_) => panic!("expected {kind:?}"),
    }
}

fn ambiguous() -> Vec<String> {
    let common = ["db/", "db//", "db/.", "db/..", ".", "..", "", "db-wal/"];
    let reserved = RESERVED.iter().map(|s| format!("db{s}"));
    let all = common.iter().chain(ALIASES).map(|s| s.to_string());
    all.chain(reserved).collect()
}

#[test]
fn refused_names_have_no_side_effects_on_create_or_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let opts = Options::default();
    // Prefix with the directory textually. Path::join would hide nothing
    // here, but an empty name must still end in a separator.
    let spell = |name: &str| format!("{}/{name}", dir.path().display());
    for name in ambiguous() {
        refused(
            Store::create(spell(&name), domain(), opts),
            ErrorKind::InvalidInput,
        );
        assert!(files(dir.path()).is_empty(), "{name}");
    }
    let mut db = Store::create(dir.path().join("db"), domain(), opts).unwrap();
    db.assign(&[1, 2], true).unwrap();
    db.sync().unwrap();
    drop(db);
    // A complete store under each reserved name must survive a refusal.
    let bytes = fs::read(dir.path().join("db")).unwrap();
    for suffix in &RESERVED[..3] {
        fs::write(dir.path().join(format!("other{suffix}")), &bytes).unwrap();
        refused(
            Store::open(spell(&format!("other{suffix}")), opts),
            ErrorKind::InvalidInput,
        );
    }
    let before = files(dir.path());
    for name in ambiguous() {
        refused(
            Store::create(spell(&name), domain(), opts),
            ErrorKind::InvalidInput,
        );
        refused(Store::open(spell(&name), opts), ErrorKind::InvalidInput);
        refused(
            Store::open_checked(spell(&name), opts, 1),
            ErrorKind::InvalidInput,
        );
        assert_eq!(files(dir.path()), before, "{name}");
    }
    let mut db = Store::open_checked(dir.path().join("db"), opts, 1).unwrap();
    assert!(db.contains_bytes(&[1, 2]).unwrap());
}

#[test]
fn separator_cannot_hide_an_unrelated_valid_wal() {
    let dir = tempfile::tempdir().unwrap();
    let opts = Options::default();
    let source = dir.path().join("source");
    let mut db = Store::create(&source, domain(), opts).unwrap();
    db.assign(&[7, 7], true).unwrap();
    db.sync().unwrap();
    // Exclusive locking on Windows still permits copying the log itself.
    let target = tempfile::tempdir().unwrap();
    let wal = target.path().join("db-wal");
    fs::copy(dir.path().join("source-wal"), &wal).unwrap();
    let before = files(target.path());
    assert!(before.values().all(|log| log.len() > 4096));
    for tail in ["/", "//", "/.", std::path::MAIN_SEPARATOR_STR] {
        let path = format!("{}/db{tail}", target.path().display());
        refused(Store::create(path, domain(), opts), ErrorKind::InvalidInput);
        assert_eq!(files(target.path()), before);
    }
    refused(
        Store::create(target.path().join("db"), domain(), opts),
        ErrorKind::AlreadyExists,
    );
    assert_eq!(files(target.path()), before);
}

#[test]
fn options_then_path_then_occupancy_precede_the_filesystem() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent").join("db");
    let taken = dir.path().join("taken");
    fs::write(&taken, b"keep").unwrap();
    let good = Options::default();
    for bad in [
        Options {
            max_changes: 0,
            ..good
        },
        Options {
            cache_kib: 31,
            ..good
        },
        Options {
            cache_kib: 1_048_577,
            ..good
        },
    ] {
        for path in [&missing, &taken] {
            refused(Store::create(path, domain(), bad), ErrorKind::InvalidInput);
            refused(Store::open(path, bad), ErrorKind::InvalidInput);
            refused(Store::open_checked(path, bad, 0), ErrorKind::InvalidInput);
        }
    }
    refused(Store::create(&missing, domain(), good), ErrorKind::NotFound);
    refused(Store::open(&missing, good), ErrorKind::NotFound);
    refused(
        Store::create(&taken, domain(), good),
        ErrorKind::AlreadyExists,
    );
    refused(
        Store::create(dir.path(), domain(), good),
        ErrorKind::AlreadyExists,
    );
    assert_eq!(
        files(dir.path()),
        BTreeMap::from([("taken".into(), b"keep".to_vec())])
    );
}

#[cfg(unix)]
#[test]
fn links_are_checked_by_name_and_by_target() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let opts = Options::default();
    let at = |name: &str| dir.path().join(name);
    drop(Store::create(at("db"), domain(), opts).unwrap());
    fs::copy(at("db"), at("old-wal")).unwrap();
    symlink(at("db"), at("alias")).unwrap();
    symlink(at("db"), at("alias-wal")).unwrap();
    symlink(at("old-wal"), at("hidden")).unwrap();
    symlink(at("nowhere"), at("dangling")).unwrap();
    refused(Store::open(at("alias-wal"), opts), ErrorKind::InvalidInput);
    refused(Store::open(at("hidden"), opts), ErrorKind::InvalidInput);
    refused(
        Store::create(at("dangling"), domain(), opts),
        ErrorKind::AlreadyExists,
    );
    assert!(!at("nowhere").exists());
    let mut db = Store::open(at("alias"), opts).unwrap();
    db.assign(&[0, 1], true).unwrap();
    db.sync().unwrap();
    assert!(at("db-wal").exists());
    // The dangling-looking name is a link we made, not SQLite's log.
    assert!(at("alias-wal").is_symlink());
}

#[cfg(feature = "change-files")]
#[test]
fn every_publisher_refuses_names_sqlite_or_the_filesystem_reuses() {
    use sultanset_store::ScanError;
    type Publish = fn(&mut Store, &mut Store, &str) -> Result<(), ScanError<std::io::Error>>;
    let publishers: &[Publish] = &[
        |a, b, p| a.publish_changes(b, p, 1000).map(drop),
        |a, b, p| a.publish_changes_v1(b, p, 1000).map(drop),
        |a, b, p| a.publish_compact_changes(b, p, 1000).map(drop),
        |a, b, p| a.publish_directional_changes(b, p, 1000).map(drop),
        |a, b, p| a.publish_packed_changes(b, p, 1000).map(drop),
        |a, b, p| a.publish_smallest_changes(b, p, 1000).map(drop),
        #[cfg(feature = "metrics")]
        |a, b, p| a.publish_packed_changes_eager(b, p, 1000).map(drop),
    ];
    let root = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let [mut a, mut b] = ["a", "b"]
        .map(|name| Store::create(root.path().join(name), domain(), Options::default()).unwrap());
    b.assign(&[0, 1], true).unwrap();
    for (i, publish) in publishers.iter().enumerate() {
        for name in ambiguous() {
            let path = format!("{}/{name}", out.path().display());
            assert!(
                matches!(publish(&mut a, &mut b, &path), Err(ScanError::Consumer(e))
                    if e.kind() == ErrorKind::InvalidInput),
                "{name}"
            );
            assert!(files(out.path()).is_empty(), "{name}");
        }
        let path = out.path().join(format!("changes{i}"));
        let path = path.to_str().unwrap();
        publish(&mut a, &mut b, path).unwrap();
        let saved = files(out.path());
        assert!(
            matches!(publish(&mut a, &mut b, path), Err(ScanError::Consumer(e))
            if e.kind() == ErrorKind::AlreadyExists)
        );
        assert_eq!(files(out.path()), saved);
        fs::remove_file(path).unwrap();
    }
    assert_eq!((a.sync().unwrap(), b.sync().unwrap()), (0, 1));
}
