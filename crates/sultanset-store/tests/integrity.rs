//! Databases whose rows are individually valid but which break the one
//! row per prefix rule that merges, point reads and edits depend on.
use rusqlite::{Connection, params};
use std::path::Path;
use sultanset::Domain;
use sultanset_store::{Error, Options, Store};

const BLOCKS: &str =
    "CREATE TABLE blocks(prefix BLOB PRIMARY KEY, data BLOB NOT NULL) STRICT, WITHOUT ROWID";

// 21 rows of two slots each. The first key in the store is unique.
fn build(path: &Path) {
    let mut s = Store::create(path, Domain::new(16).unwrap(), Options::default()).unwrap();
    for key in 0..42u16 {
        s.assign(&key.to_be_bytes(), true).unwrap();
    }
    assert_eq!(s.sync().unwrap(), 1);
}

#[test]
fn open_requires_exactly_one_metadata_record() {
    for damage in [
        "PRAGMA ignore_check_constraints=ON; INSERT INTO state SELECT 2,data FROM state",
        "DELETE FROM state",
        "CREATE TABLE copy AS SELECT * FROM state; DROP TABLE state;
         ALTER TABLE copy RENAME TO state; INSERT INTO state SELECT * FROM state",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        build(&path);
        Connection::open(&path)
            .unwrap()
            .execute_batch(damage)
            .unwrap();
        assert!(
            matches!(
                Store::open_checked(&path, Options::default(), 1),
                Err(Error::Corrupt)
            ),
            "{damage}"
        );
    }
}

fn row(prefix: [u8; 2], first: u16) -> Vec<u8> {
    let mut data = [first.to_be_bytes(), (first + 1).to_be_bytes()].concat();
    let crc = crc32fast::hash(&[&prefix[..], &data].concat());
    data.extend(crc.to_be_bytes());
    data
}

fn replace_table(db: &Connection, sql: &str, prefix: impl Fn(u16) -> [u8; 2]) {
    db.execute_batch(&format!("DROP TABLE blocks; {sql}"))
        .unwrap();
    for i in 0..21 {
        let prefix = prefix(i);
        db.execute(
            "INSERT INTO blocks(prefix,data) VALUES(?1,?2)",
            params![prefix, row(prefix, 2 * i)],
        )
        .unwrap();
    }
}

#[test]
fn a_table_without_the_unique_key_is_rejected_on_open() {
    for sql in [
        "CREATE TABLE blocks(prefix BLOB, data BLOB)",
        "CREATE TABLE blocks(prefix BLOB NOT NULL, data BLOB NOT NULL) STRICT",
        "CREATE TABLE blocks(prefix BLOB, data BLOB, PRIMARY KEY(prefix,data)) STRICT, WITHOUT ROWID",
        "CREATE TABLE blocks(prefix BLOB, data BLOB, PRIMARY KEY(data,prefix)) STRICT, WITHOUT ROWID",
        "CREATE TABLE rows(prefix BLOB, data BLOB); CREATE VIEW blocks AS SELECT * FROM rows;
         CREATE TRIGGER put INSTEAD OF INSERT ON blocks BEGIN
           INSERT INTO rows VALUES(new.prefix,new.data); END",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        build(&path);
        replace_table(&Connection::open(&path).unwrap(), sql, |_| [0, 0]);
        for result in [
            Store::open(&path, Options::default()),
            Store::open_checked(&path, Options::default(), 1),
        ] {
            assert!(matches!(result, Err(Error::Corrupt)), "{sql}");
        }
    }
}

// Both keys give the same record layout, so rewriting the declaration
// models a damaged tree under an intact schema.
fn duplicates_under_the_real_schema(path: &Path) {
    let db = Connection::open(path).unwrap();
    let composite = "CREATE TABLE blocks(prefix BLOB, data BLOB, PRIMARY KEY(prefix,data)) \
                     STRICT, WITHOUT ROWID";
    replace_table(&db, composite, |_| [0, 0]);
    db.execute_batch("PRAGMA writable_schema=ON").unwrap();
    db.execute(
        "UPDATE sqlite_schema SET sql=?1 WHERE name='blocks'",
        [BLOCKS],
    )
    .unwrap();
    db.execute_batch("PRAGMA writable_schema=RESET").unwrap();
}

#[test]
fn duplicate_rows_fail_the_checked_open_even_with_a_matching_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    build(&path);
    duplicates_under_the_real_schema(&path);
    // Plain open checks only metadata and the declared table.
    let mut s = Store::open(&path, Options::default()).unwrap();
    assert_eq!(s.cardinality().unwrap(), 42.into());
    let mut seen = Vec::new();
    assert!(matches!(s.scan(|k| seen.push(k[1])), Err(Error::Corrupt)));
    assert_eq!(seen, [0, 1]);
    assert!(matches!(s.sync(), Err(Error::Reopen)));
    drop(s);
    assert!(matches!(
        Store::open_checked(&path, Options::default(), 1),
        Err(Error::Corrupt)
    ));
}

#[cfg(feature = "change-files")]
#[test]
fn the_writer_that_panicked_now_reports_a_corrupt_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    build(&path);
    duplicates_under_the_real_schema(&path);
    for reverse in [false, true] {
        let mut bad = Store::open(&path, Options::default()).unwrap();
        let peer = dir.path().join(format!("peer{reverse}"));
        let mut good = Store::create(peer, Domain::new(16).unwrap(), Options::default()).unwrap();
        let (old, new) = if reverse {
            (&mut bad, &mut good)
        } else {
            (&mut good, &mut bad)
        };
        let mut out = Vec::new();
        let result = old.write_smallest_changes(new, &mut out, u64::MAX);
        assert!(matches!(
            result,
            Err(sultanset_store::ScanError::Store(Error::Corrupt))
        ));
        assert!(out.is_empty());
        assert!(matches!(bad.generation(), Err(Error::Reopen)));
        assert_eq!(good.generation().unwrap(), 0);
    }
}

#[test]
fn an_extra_unique_index_cannot_displace_a_different_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut s = Store::create(&path, Domain::new(32).unwrap(), Options::default()).unwrap();
    s.assign(&1u32.to_be_bytes(), true).unwrap();
    s.sync().unwrap();
    drop(s);
    let edit = |sql: &str| Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    edit("CREATE UNIQUE INDEX extra ON blocks(length(data))");
    for result in [
        Store::open(&path, Options::default()),
        Store::open_checked(&path, Options::default(), 1),
    ] {
        assert!(matches!(result, Err(Error::Corrupt)));
    }
    edit("DROP INDEX extra");
    let mut s = Store::open_checked(&path, Options::default(), 1).unwrap();
    s.assign(&0x01000001u32.to_be_bytes(), true).unwrap();
    s.sync().unwrap();
    drop(s);
    let mut s = Store::open_checked(&path, Options::default(), 2).unwrap();
    assert!(s.contains_bytes(&1u32.to_be_bytes()).unwrap());
    assert!(s.contains_bytes(&0x01000001u32.to_be_bytes()).unwrap());
}

#[test]
fn writes_use_column_names_even_if_the_table_was_reordered() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    build(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE blocks RENAME TO old;
         CREATE TABLE blocks(data BLOB NOT NULL, prefix BLOB PRIMARY KEY) STRICT, WITHOUT ROWID;
         INSERT INTO blocks SELECT data,prefix FROM old; DROP TABLE old;",
        )
        .unwrap();
    let mut s = Store::open_checked(&path, Options::default(), 1).unwrap();
    s.assign(&42u16.to_be_bytes(), true).unwrap();
    s.sync().unwrap();
    drop(s);
    let mut s = Store::open_checked(&path, Options::default(), 1).unwrap();
    assert_eq!(s.cardinality().unwrap(), 43.into());
    assert!(s.contains_bytes(&42u16.to_be_bytes()).unwrap());
}

// An AFTER INSERT trigger could delete each block as it is written, while
// sync still acknowledged a count that includes it.
#[test]
fn databases_with_triggers_are_rejected_on_open() {
    for trigger in [
        "CREATE TRIGGER t AFTER INSERT ON blocks BEGIN
           DELETE FROM blocks WHERE prefix=new.prefix; END",
        "CREATE TRIGGER t BEFORE DELETE ON blocks BEGIN SELECT RAISE(IGNORE); END",
        "CREATE TRIGGER t AFTER UPDATE ON state BEGIN DELETE FROM blocks; END",
        "CREATE TABLE other(x); CREATE TRIGGER t AFTER INSERT ON other BEGIN SELECT 1; END",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        build(&path);
        let edit = |sql: &str| Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        edit(trigger);
        for result in [
            Store::open(&path, Options::default()),
            Store::open_checked(&path, Options::default(), 1),
        ] {
            assert!(matches!(result, Err(Error::Corrupt)), "{trigger}");
        }
        // Refusal changed nothing. The trigger was the only objection.
        edit("DROP TRIGGER t");
        let s = Store::open_checked(&path, Options::default(), 1).unwrap();
        assert_eq!(s.cardinality().unwrap(), 42.into());
    }
}
