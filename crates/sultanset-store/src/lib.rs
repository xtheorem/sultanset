//! Single-writer, explicit disk sets. Edits are visible on this handle
//! until `sync` commits them or dropping the handle abandons them.
//! Use local files and keep the SQLite WAL together with the database.
//! A working database is not a portable snapshot.
#![forbid(unsafe_code)]

mod batch;
mod block;
#[cfg(feature = "change-files")]
mod change_file;
#[cfg(feature = "change-files")]
pub use change_file::{ChangeFile, ChangeFormat, ChangeLimit, ChangePlan};
mod comparison;
mod cursor;
#[cfg(test)]
mod failures;
mod intersection;
mod location;
mod pager;
#[cfg(feature = "parallel")]
pub mod parallel;
mod state;

use block::Block;
pub use comparison::{Change, ScanError, StoreComparison};
use rusqlite::{Connection, OptionalExtension, params};
use std::{fmt, path::Path};
use sultanset::{Count, Domain};

#[derive(Debug)]
/// A rejected request or storage failure. Reopen failed handles before further use.
#[non_exhaustive]
pub enum Error {
    /// Filesystem, connection setup or configuration failure. The kind is
    /// [`std::io::ErrorKind::WouldBlock`] when another connection holds the
    /// database.
    Io(std::io::Error),
    /// SQLite operation failed.
    Sql(rusqlite::Error),
    /// An address, domain or set conversion failed validation.
    Key(sultanset::Error),
    /// Invalid schema, metadata, block or aggregate count.
    Corrupt,
    /// Recovered generation is below the caller's minimum.
    StaleGeneration {
        /// Minimum acceptable generation.
        expected_at_least: u64,
        /// Generation recorded in the opened store.
        found: u64,
    },
    /// Commit the current transaction before retrying.
    BatchFull,
    /// Split the submitted batch into smaller groups.
    BatchTooLarge,
    /// The handle has failed. Drop and reopen it.
    Reopen,
    /// The explicit count or generation exceeds 64 bits.
    Overflow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Sql(e) => e.fmt(f),
            Self::Key(e) => e.fmt(f),
            Self::Corrupt => f.write_str("invalid store schema, metadata, block or count"),
            Self::StaleGeneration {
                expected_at_least,
                found,
            } => write!(
                f,
                "recovered generation {found}, expected at least {expected_at_least}"
            ),
            Self::BatchFull => f.write_str("sync the current batch before making more changes"),
            Self::BatchTooLarge => {
                f.write_str("split input into at most max_changes assignments per call")
            }
            Self::Reopen => {
                f.write_str("storage failure, drop and reopen to check the last generation")
            }
            Self::Overflow => f.write_str("explicit count or generation exceeds u64"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Sql(e) => Some(e),
            Self::Key(e) => Some(e),
            _ => None,
        }
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
/// Result of a store operation.
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug)]
/// Page cache and transaction limits for a local store.
pub struct Options {
    /// SQLite page cache target in KiB. Does not cap total process memory.
    pub cache_kib: u32,
    /// Positive maximum assignments per batch call and changes per transaction.
    /// A batch charges only its final change for each distinct key.
    pub max_changes: u32,
}
impl Options {
    // Always runs before the first filesystem access.
    fn validate(self) -> Result<()> {
        if self.max_changes == 0 {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "max_changes must be positive",
            )));
        }
        pager::check_cache(self.cache_kib).map_err(Error::Io)
    }

    fn connect(self, path: &Path, create: bool) -> Result<Connection> {
        pager::connect(path, create, self.cache_kib).map_err(Error::Io)
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            cache_kib: 1024,
            max_changes: 65536,
        }
    }
}

// Point reads and replacement writes need one row per prefix. Require the
// key that enforces it. This catches a rebuilt or converted table, while
// the cursor still checks the order of the rows actually stored.
fn check_schema(db: &Connection) -> Result<()> {
    let columns: i64 = db.query_row(
        "SELECT count(*) FROM pragma_table_list AS t, pragma_table_info(t.name) AS c
         WHERE t.schema='main' AND t.name='blocks' AND t.type='table'
           AND t.ncol=2 AND t.wr=1 AND t.strict=1 AND c.type='BLOB' AND c.\"notnull\"=1
           AND ((c.name='prefix' AND c.pk=1) OR (c.name='data' AND c.pk=0))",
        [],
        |row| row.get(0),
    )?;
    if columns != 2 {
        return Err(Error::Corrupt);
    }
    // Triggers can rewrite acknowledged edits. A second uniqueness rule
    // can make a write conflict with a completely different prefix.
    let altered: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='trigger')
             OR EXISTS(SELECT 1 FROM pragma_index_list('blocks')
                       WHERE \"unique\"=1 AND origin!='pk')",
        [],
        |row| row.get(0),
    )?;
    if altered {
        return Err(Error::Corrupt);
    }
    Ok(())
}

/// An exclusive handle to a local database. Call [`Self::sync`] to commit pending edits.
pub struct Store {
    db: Connection,
    domain: Domain,
    count: u64,
    generation: u64,
    cache: Option<Block>,
    changes: u32,
    limit: u32,
    failed: bool,
    #[cfg(feature = "metrics")]
    flushes: u64,
    #[cfg(feature = "metrics")]
    reads: u64,
    #[cfg(feature = "metrics")]
    lookups: u64,
    #[cfg(all(feature = "metrics", feature = "parallel"))]
    preparation: std::time::Duration,
}

/// A summary without members, cached blocks or the database path.
impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("domain", &self.domain)
            .field("count", &self.count)
            .field("generation", &self.generation)
            .field("pending_changes", &self.changes)
            .field("max_changes", &self.limit)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Initialize a new store in a trusted local directory. Never replaces
    /// an existing file. Prepare the schema privately before publishing the
    /// closed database. If the final open fails, a complete database may
    /// already exist. Inspect it with [`Self::open_checked`] before retrying.
    /// Do not race creation with changes to the path or its SQLite sidecars.
    ///
    /// The path must end in a file name. A trailing separator, `.` or `..`
    /// is refused, as is a name ending in `-wal`, `-shm` or `-journal` in
    /// any letter case. SQLite deletes or replaces such files when it opens
    /// the database they appear to belong to. On Windows names containing
    /// `:` are refused too, and trailing dots and spaces are ignored in
    /// these checks. Options are checked first, then the path, then for an
    /// existing file, link or sidecar, all before anything is created.
    pub fn create(path: impl AsRef<Path>, domain: Domain, options: Options) -> Result<Self> {
        Self::create_with(path.as_ref(), options, |db| {
            db.execute_batch("BEGIN IMMEDIATE;
            CREATE TABLE state(id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL) STRICT;
            CREATE TABLE blocks(prefix BLOB PRIMARY KEY, data BLOB NOT NULL) STRICT, WITHOUT ROWID;")?;
            db.execute(
                "INSERT INTO state VALUES(1,?1)",
                [state::encode(domain, 0, 0)],
            )?;
            db.execute_batch("COMMIT")?;
            Ok(())
        })
    }

    fn create_with(
        path: &Path,
        options: Options,
        initialize: impl FnOnce(&Connection) -> Result<()>,
    ) -> Result<Self> {
        options.validate()?;
        let path = location::resolve(path).map_err(Error::Io)?;
        let parent = path
            .parent()
            .ok_or_else(|| Error::Io(std::io::ErrorKind::InvalidInput.into()))?;
        // Refuse early for a clear error and no wasted work. Publication
        // below still decides a race without replacing anything.
        pager::check_vacant(&path, "database path already exists").map_err(Error::Io)?;
        pager::check_sidecars(&path).map_err(Error::Io)?;
        // Only the private directory belongs to us. Never unlink names
        // supplied by the caller on a failed create or a collision.
        let dir = tempfile::tempdir_in(parent).map_err(Error::Io)?;
        let staged = dir.path().join("db");
        let db = options.connect(&staged, true)?;
        initialize(&db)?;
        // SQLite close performs the final checkpoint. Never publish a DB
        // that still needs its WAL, even if close itself returned success.
        db.close().map_err(|(_, e)| Error::Sql(e))?;
        pager::check_sidecars(&staged).map_err(Error::Io)?;
        pager::check_sidecars(&path).map_err(Error::Io)?;
        tempfile::TempPath::try_from_path(staged)
            .map_err(Error::Io)?
            .persist_noclobber(&path)
            .map_err(|e| Error::Io(e.error))?;
        Self::open(path, options)
    }

    /// Open exclusively. Metadata and the block table's schema are checked
    /// here, blocks on access. Triggers and extra unique indexes on the
    /// block table are refused.
    /// Call `scan` to check every stored block and the aggregate count.
    ///
    /// The database must be writable, even if no edits follow. If another
    /// connection holds it, this returns [`Error::Io`] with kind
    /// [`std::io::ErrorKind::WouldBlock`] without waiting.
    ///
    /// The path rules of [`Self::create`] apply to the given name and to the
    /// target of any links, which is where SQLite keeps the sidecars. If a
    /// store already has a reserved name, close it and rename the database
    /// together with any sidecars of its own, keeping their suffixes.
    /// Hard links are not detected. Always use the same name for a store,
    /// since the WAL is found by name.
    pub fn open(path: impl AsRef<Path>, options: Options) -> Result<Self> {
        options.validate()?;
        let path = location::resolve(path.as_ref())
            .and_then(|path| path.canonicalize())
            .map_err(Error::Io)?;
        location::check(&path).map_err(Error::Io)?;
        let db = options.connect(&path, false)?;
        Self::load(db, options)
    }

    /// Require at least the last generation the caller remembers for this
    /// database, then validate all blocks and recount before accepting edits.
    /// This detects an older valid copy, but cannot establish database identity.
    pub fn open_checked(
        path: impl AsRef<Path>,
        options: Options,
        expected_at_least: u64,
    ) -> Result<Self> {
        let mut db = Self::open(path, options)?;
        if db.generation < expected_at_least {
            return Err(Error::StaleGeneration {
                expected_at_least,
                found: db.generation,
            });
        }
        db.scan(|_| {})?;
        Ok(db)
    }

    fn load(db: Connection, options: Options) -> Result<Self> {
        check_schema(&db)?;
        // A lookup by id alone would silently ignore an additional state
        // record. Refuse ambiguity before trusting a generation or count.
        let (domain, count, generation) = {
            let mut stmt = db.prepare("SELECT id,data FROM state LIMIT 2")?;
            let mut rows = stmt.query([])?;
            let row = rows.next()?.ok_or(Error::Corrupt)?;
            if row.get_ref(0)?.as_i64() != Ok(1) {
                return Err(Error::Corrupt);
            }
            let state = state::decode(row.get_ref(1)?.as_blob().map_err(|_| Error::Corrupt)?)?;
            if rows.next()?.is_some() {
                return Err(Error::Corrupt);
            }
            state
        };
        Ok(Self {
            db,
            domain,
            count,
            generation,
            cache: None,
            changes: 0,
            limit: options.max_changes,
            failed: false,
            #[cfg(feature = "metrics")]
            flushes: 0,
            #[cfg(feature = "metrics")]
            reads: 0,
            #[cfg(feature = "metrics")]
            lookups: 0,
            #[cfg(all(feature = "metrics", feature = "parallel"))]
            preparation: std::time::Duration::ZERO,
        })
    }

    /// The fixed width and length recorded at creation.
    pub fn domain(&self) -> Domain {
        self.domain
    }
    /// Last acknowledged or recovered generation. A failed sync requires reopen.
    pub fn generation(&self) -> Result<u64> {
        self.ready()?;
        Ok(self.generation)
    }
    /// Current member count including pending edits. Use a full scan to verify the total.
    pub fn cardinality(&self) -> Result<Count> {
        self.ready()?;
        Ok(self.count.into())
    }

    fn ready(&self) -> Result<()> {
        if self.failed {
            return Err(Error::Reopen);
        }
        Ok(())
    }

    // Even reads can evict a dirty block. SQLite may automatically roll back
    // on I/O errors. Never continue from a stale count or retry a partial batch.
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.ready()?;
        self.failed = true;
        let result = f(self);
        if result.is_ok() || matches!(result, Err(Error::BatchFull)) {
            self.failed = false;
        }
        result
    }

    /// Successful dirty block writes to SQLite since open, including deletes.
    /// This counts SQL statements, irrespective of commit or physical I/O.
    #[cfg(feature = "metrics")]
    pub fn block_flushes(&self) -> u64 {
        self.flushes
    }

    /// Stored rows fetched by scans and point reads since open. Excludes
    /// absent prefixes and cache hits. This measures logical rows, not I/O.
    #[cfg(feature = "metrics")]
    pub fn block_reads(&self) -> u64 {
        self.reads
    }

    /// Point queries issued since open, including misses but excluding cache hits.
    #[cfg(feature = "metrics")]
    pub fn block_lookups(&self) -> u64 {
        self.lookups
    }

    fn flush_block(&mut self) -> Result<()> {
        let Some(b) = self.cache.as_mut().filter(|b| b.dirty) else {
            return Ok(());
        };
        if self.db.is_autocommit() {
            return Err(Error::Reopen);
        }
        if let Some(bytes) = b.encode() {
            self.db
                .prepare_cached(
                    "INSERT INTO blocks(prefix,data) VALUES(?1,?2)
                     ON CONFLICT(prefix) DO UPDATE SET data=excluded.data",
                )?
                .execute(params![b.prefix, bytes])?;
        } else {
            self.db
                .prepare_cached("DELETE FROM blocks WHERE prefix=?1")?
                .execute([&b.prefix])?;
        }
        b.dirty = false;
        #[cfg(feature = "metrics")]
        {
            self.flushes = self.flushes.saturating_add(1);
        }
        Ok(())
    }

    fn select(&mut self, key: &[u8]) -> Result<usize> {
        let mut scratch = [0; 128];
        let (prefix, slot) = block::split(key, &mut scratch);
        if self.cache.as_ref().is_none_or(|b| b.prefix != prefix) {
            self.flush_block()?;
            let bytes: Option<Vec<u8>> = self
                .db
                .prepare_cached("SELECT data FROM blocks WHERE prefix=?1")?
                .query_row([prefix], |row| row.get(0))
                .optional()?;
            #[cfg(feature = "metrics")]
            {
                self.lookups = self.lookups.saturating_add(1);
                self.reads = self.reads.saturating_add(u64::from(bytes.is_some()));
            }
            self.cache = Some(match bytes {
                None => Block::empty(prefix.to_vec()),
                Some(data) => Block::decode(self.domain, prefix.to_vec(), &data)?,
            });
        }
        Ok(slot)
    }

    /// Validate a fixed-width big-endian key and query its current membership.
    pub fn contains_bytes(&mut self, key: &[u8]) -> Result<bool> {
        self.ready()?;
        self.domain.address(key).map_err(Error::Key)?;
        self.guarded(|s| {
            let slot = s.select(key)?;
            Ok(s.cache.as_ref().unwrap().contains(slot))
        })
    }

    /// Return whether membership changed. On BatchFull, sync and retry this key.
    pub fn assign(&mut self, key: &[u8], present: bool) -> Result<bool> {
        self.ready()?;
        self.domain.address(key).map_err(Error::Key)?;
        self.guarded(|s| s.apply(key, present))
    }

    /// Apply at most `Options::max_changes` assignments without syncing.
    /// The last value for each key wins. Return the number of distinct keys
    /// whose final membership differs from the visible set before the call.
    ///
    /// A bad key, `BatchTooLarge` or `BatchFull` leaves all prior edits intact
    /// and applies none of this call. Split oversized input in original order.
    /// On `BatchFull`, sync and retry the entire call. After storage failure,
    /// drop and reopen to recover the last committed generation.
    pub fn assign_batch(&mut self, edits: &[(&[u8], bool)]) -> Result<usize> {
        self.group(edits, batch::Batch::new)
    }

    fn group<'a>(
        &mut self,
        edits: &'a [(&'a [u8], bool)],
        prepare: impl FnOnce(Domain, u32, &'a [(&'a [u8], bool)]) -> Result<batch::Batch<'a>>,
    ) -> Result<usize> {
        self.ready()?;
        #[cfg(all(feature = "metrics", feature = "parallel"))]
        let start = std::time::Instant::now();
        let batch = prepare(self.domain, self.limit, edits)?;
        #[cfg(all(feature = "metrics", feature = "parallel"))]
        {
            self.preparation += start.elapsed();
        }
        self.guarded(|s| {
            // Usually every input would fit. Only read ahead when no-ops
            // or repeated keys could make the difference to admission.
            let mut remaining = s.limit - s.changes;
            if edits.len() > remaining as usize {
                for (key, present) in batch.winners() {
                    let slot = s.select(key)?;
                    if s.cache.as_ref().unwrap().contains(slot) != present {
                        remaining = remaining.checked_sub(1).ok_or(Error::BatchFull)?;
                    }
                }
            }
            let before = s.changes;
            for (key, present) in batch.winners() {
                s.apply(key, present)?;
            }
            Ok((s.changes - before) as usize)
        })
    }

    fn apply(&mut self, key: &[u8], present: bool) -> Result<bool> {
        let slot = self.select(key)?;
        let b = self.cache.as_mut().unwrap();
        if b.contains(slot) == present {
            return Ok(false);
        }
        if self.changes == self.limit {
            return Err(Error::BatchFull);
        }
        if self.changes == 0 {
            self.db.execute_batch("BEGIN IMMEDIATE")?;
        }
        self.count = if present {
            self.count.checked_add(1).ok_or(Error::Overflow)?
        } else {
            self.count.checked_sub(1).ok_or(Error::Corrupt)?
        };
        b.toggle(slot);
        self.changes += 1;
        Ok(true)
    }

    /// Commit edits, count and generation together under SQLite WAL + FULL.
    /// An empty sync returns the current generation. After a storage error
    /// drop and reopen. A commit with a lost reply might have succeeded.
    /// Durability across power loss is not claimed on macOS, where SQLite's
    /// default sync does not flush the drive cache.
    pub fn sync(&mut self) -> Result<u64> {
        self.guarded(|s| {
            if s.changes == 0 {
                return Ok(s.generation);
            }
            s.flush_block()?;
            let next = s.generation.checked_add(1).ok_or(Error::Overflow)?;
            if s.db.is_autocommit()
                || s.db.execute(
                    "UPDATE state SET data=?1 WHERE id=1",
                    [state::encode(s.domain, s.count, next)],
                )? != 1
            {
                return Err(Error::Corrupt);
            }
            s.db.execute_batch("COMMIT")?;
            s.generation = next;
            s.changes = 0;
            Ok(next)
        })
    }

    /// Visit the current view in numeric order, including unsynced changes.
    /// A failed scan may already have delivered a prefix to the callback.
    pub fn scan(&mut self, visit: impl FnMut(&[u8])) -> Result<()> {
        self.guarded(|s| s.scan_inner(visit))
    }

    fn scan_inner(&mut self, mut visit: impl FnMut(&[u8])) -> Result<()> {
        self.walk_blocks(|b| b.visit(&mut visit))
    }

    fn walk_blocks(&mut self, mut visit: impl FnMut(&Block<&[u8]>)) -> Result<()> {
        self.with_blocks(|rows| {
            while let Some(block) = rows.next()? {
                visit(&block);
            }
            Ok(())
        })
    }

    /// Materialize a bounded copy of the visible set for algebra or snapshot
    /// export. This does not commit any pending changes. For large sets use scan.
    pub fn to_packed(&mut self, member_limit: usize) -> Result<sultanset::Set> {
        self.ready()?;
        let n =
            usize::try_from(self.count).map_err(|_| Error::Key(sultanset::Error::OutputLimit))?;
        if n > member_limit {
            return Err(Error::Key(sultanset::Error::OutputLimit));
        }
        let size = n
            .checked_mul(self.domain.byte_len())
            .ok_or(Error::Key(sultanset::Error::Capacity))?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| Error::Key(sultanset::Error::Capacity))?;
        self.guarded(|s| {
            s.scan_inner(|k| bytes.extend_from_slice(k))?;
            sultanset::Set::from_sorted_bytes(s.domain, bytes).map_err(|_| Error::Corrupt)
        })
    }
}
