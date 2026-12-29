//! Shared pager policy for the block store and the row-per-key experiment.
use rusqlite::{Connection, OpenFlags, limits::Limit};
use std::{path::Path, time::Duration};

// SQLite appends each of these to the database's full name.
pub const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

pub fn check_cache(cache_kib: u32) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    if !(32..=1_048_576).contains(&cache_kib) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "cache must be 32..=1048576 KiB",
        ));
    }
    Ok(())
}

pub fn connect(path: &Path, create: bool, cache_kib: u32) -> std::io::Result<Connection> {
    check_cache(cache_kib)?;
    if create {
        check_sidecars(path)?;
        std::fs::File::create_new(path)?;
    }
    // An absolute filename and no URI or CREATE flag, including on reopen.
    let db = Connection::open_with_flags(
        path.canonicalize()?,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(classify)?;
    configure(&db, create, cache_kib).map_err(classify)?;
    Ok(db)
}

// Let callers tell a database in use from one that cannot be opened.
fn classify(error: rusqlite::Error) -> std::io::Error {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    use std::io::{Error, ErrorKind};
    match error.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => Error::new(ErrorKind::WouldBlock, error),
        _ => Error::other(error),
    }
}

// A dangling link still occupies the name.
pub fn check_vacant(path: &Path, occupied: &'static str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(Error::new(ErrorKind::AlreadyExists, occupied)),
    }
}

pub fn check_sidecars(path: &Path) -> std::io::Result<()> {
    for suffix in SIDECARS {
        let mut sibling = path.as_os_str().to_owned();
        sibling.push(suffix);
        check_vacant(Path::new(&sibling), "SQLite sidecar already exists")?;
    }
    Ok(())
}

fn configure(db: &Connection, create: bool, cache_kib: u32) -> rusqlite::Result<()> {
    db.busy_timeout(Duration::ZERO)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 16384)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA locking_mode=EXCLUSIVE;
                      PRAGMA mmap_size=0; PRAGMA cache_spill=ON;",
    )?;
    db.pragma_update(None, "cache_size", -(cache_kib as i32))?;
    let journal = if create {
        "PRAGMA journal_mode=WAL"
    } else {
        "PRAGMA journal_mode"
    };
    let mode: String = db.query_row(journal, [], |row| row.get(0))?;
    db.execute_batch("PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=256;")?;
    let sync: i32 = db.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
    let lock: String = db.query_row("PRAGMA locking_mode", [], |row| row.get(0))?;
    if mode != "wal" || sync != 2 || lock != "exclusive" {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}
