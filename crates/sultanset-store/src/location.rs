//! Which local paths can name a database or a published file. Everything
//! here is lexical, so callers can refuse a name before any side effect.
use crate::pager::SIDECARS;
use std::{
    ffi::OsStr,
    io::{Error, ErrorKind, Result},
    path::{Path, PathBuf, is_separator},
};

fn invalid(reason: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, reason)
}

/// Resolve a path that names a file outright. Both the spelling and its
/// absolute form must qualify, since resolution can hide a trailing
/// separator, a dot segment or, on Windows, trailing dots and spaces.
pub(crate) fn resolve(path: &Path) -> Result<PathBuf> {
    check(path)?;
    let path = std::path::absolute(path)?;
    check(&path)?;
    Ok(path)
}

/// Check one spelling. Also applied to the target of links on reopen.
pub(crate) fn check(path: &Path) -> Result<()> {
    // Path::file_name ignores trailing separators and `.` segments. Look
    // at the raw text first. Separators are ASCII in this encoding.
    let raw = path.as_os_str().as_encoded_bytes();
    let last = raw
        .rsplit(|&b| b.is_ascii() && (b == b'/' || is_separator(char::from(b))))
        .next()
        .unwrap_or_default();
    if matches!(last, b"" | b"." | b"..") {
        return Err(invalid("expected a path ending in a file name"));
    }
    // A Windows drive or share alone has text but no name.
    let name = path
        .file_name()
        .ok_or_else(|| invalid("expected a path ending in a file name"))?;
    check_name(name)
}

fn check_name(name: &OsStr) -> Result<()> {
    let name = name.to_string_lossy();
    let mut name = &*name;
    if cfg!(windows) {
        // `db-wal::$DATA` is another spelling of `db-wal`.
        if name.contains(':') {
            return Err(invalid("file name must not select a Windows stream"));
        }
        // Win32 drops these when it resolves a name.
        name = name.trim_end_matches(['.', ' ']);
        if name.is_empty() {
            return Err(invalid("expected a path ending in a file name"));
        }
    }
    // Refuse every case on every platform. A directory or a mounted share
    // can ignore case on Unix too. Uppercasing also folds the long s.
    let upper = name.to_uppercase();
    if SIDECARS
        .iter()
        .any(|suffix| upper.ends_with(&suffix.to_ascii_uppercase()))
    {
        return Err(invalid(
            "names ending in -wal, -shm or -journal are reserved for SQLite",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(path: &str) {
        let kind = resolve(Path::new(path)).map_err(|e| e.kind());
        assert_eq!(kind, Err(ErrorKind::InvalidInput), "{path:?}");
    }

    #[test]
    fn paths_must_spell_out_a_file_name() {
        for path in [
            "", "/", ".", "..", "./", "../", "db/", "db//", "db/.", "db/./", "db/..", "a/db/",
        ] {
            refused(path);
        }
        for path in [
            "db", "./db", "a/../db", "a//db", "db.sdc", ".db", "..db", "wal",
        ] {
            let resolved = resolve(Path::new(path)).unwrap();
            assert!(resolved.is_absolute());
            assert_eq!(resolved.file_name(), Path::new(path).file_name());
        }
    }

    #[test]
    fn sidecar_suffixes_are_reserved_in_any_case() {
        for suffix in ["-wal", "-WAL", "-Shm", "-\u{17f}hm", "-journal", "-JouRnal"] {
            for stem in ["", "stock.db", "a/stock.db", "a-b", "\u{e9}"] {
                refused(&format!("{stem}{suffix}"));
            }
        }
        // Only a whole suffix of the final name collides.
        for path in ["db-wal.db", "db-wal2", "dbwal", "a-wal/db", "db-journals"] {
            resolve(Path::new(path)).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_names_keep_their_own_spelling() {
        use std::os::unix::ffi::OsStrExt;
        refused("db-wal/");
        for path in ["db\\", "db:x", "db-wal.", "db "] {
            assert!(resolve(Path::new(path)).unwrap().ends_with(path));
        }
        let bytes = |b| check(Path::new(OsStr::from_bytes(b)));
        bytes(b"\xffdb").unwrap();
        assert!(bytes(b"\xff-wal").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_aliases_cannot_hide_a_separator_or_suffix() {
        for path in [
            "db\\",
            "db\\\\",
            "a/db\\",
            "db\\.",
            "db\\..",
            "db\\...",
            "db\\ ",
            "db/. ",
            ".. ",
            "C:",
            "C:\\",
            "C:.",
            "\\\\server\\share",
            "\\\\?\\C:\\db\\",
            "\\\\?\\C:\\db/",
            "db-wal.",
            "db-wal ",
            "db-WAL. .",
            "a\\db-shm",
            "C:db-journal",
            "\\\\?\\C:\\db-wal",
            "\\\\?\\C:\\db-wal.",
            "db::$DATA",
            "db-wal::$DATA",
            "db:stream",
            "a\\db:x",
            "\\\\?\\C:\\db:x",
            "NUL",
        ] {
            refused(path);
        }
        for path in ["db.", "a\\db", "C:\\db", "C:db", "\\\\?\\C:\\db"] {
            assert!(resolve(Path::new(path)).unwrap().ends_with("db"), "{path}");
        }
    }
}
