# SultanSet Store

Use a local SQLite working set when explicit keys outgrow a convenient
in-memory list. Keys follow SultanSet's fixed-width big-endian encoding
for widths of 1 through 1,024 bits. The store supports up to `u64::MAX`
members. Building the bundled SQLite dependency requires a C compiler.

Use Rust 1.89 or newer. Add `sultanset = "0.2.0"`
and `sultanset-store = "0.2.0"` under `[dependencies]` in your
application's `Cargo.toml`. The example also uses `tempfile = "3"`.
See the [API documentation](https://docs.rs/sultanset-store/0.2.0/sultanset_store/)
or [build from source](https://github.com/xtheorem/sultanset#rust-from-a-checkout).

## Create and reopen a store

```rust
use sultanset::Domain;
use sultanset_store::{Options, Store};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("stock.db");
    let mut db = Store::create(&path, Domain::new(256)?, Options::default())?;
    db.assign(&[42; 32], true)?;
    let generation = db.sync()?;
    drop(db);
    let mut db = Store::open_checked(&path, Options::default(), generation)?;
    assert!(db.contains_bytes(&[42; 32])?);
    Ok(())
}
```

The example uses `tempfile` for disposable storage. Supply a new path
in a trusted directory for real data. Creation prepares the database in
a private temporary directory beside the destination. If the final open
fails, inspect the destination before retrying. Never delete files
based solely on a failed create. Use one handle per database.
Call `sync` to commit. Dropping the handle abandons pending edits.
Keep the database together with its SQLite sidecars. After a storage
failure, reopen and check the last acknowledged generation. Keep
independent original data. The working format is experimental.

## Paths

SQLite keeps its sidecars beside the database, under the database name
plus `-wal`, `-shm` or `-journal`. It can delete or replace a file with
such a name when the database is opened. Stores and published change
files therefore refuse these names before touching the filesystem.

- End the path in a file name. A trailing separator, `.` or `..` is an
  error, on create, open and publication.
- Do not end the name in a sidecar suffix, in any letter case and on any
  platform. `stock-wal.db` is fine. `stock.db-WAL` is not.
- On Windows, trailing dots and spaces do not hide a suffix. Names
  containing `:` are refused because they select a stream of another file.
- Creation refuses an existing file, link or sidecar before it stages
  anything. Publication never replaces a file that appears later.
- Opening follows symbolic links and also checks the target's name. Hard
  links are not detected. Open a store by one name only, because a
  second name would miss its WAL.

To open an older store that has a reserved name, close it and rename the
database together with any sidecars of its own. For example, rename
`a-wal` to `b.db` and `a-wal-wal` to `b.db-wal`.

## Access and durability

- Opening needs write access to the database and its directory, even
  for queries alone. There is no read-only mode.
- One connection holds the database at a time. A second open fails at
  once with `Error::Io` of kind `WouldBlock`. Close the other handle
  before retrying.
- `sync` relies on SQLite WAL with `synchronous=FULL` and on the system
  and drive honoring flushes. macOS is outside the durability claim
  for power loss, because SQLite's default sync there does not flush
  the drive cache.
- On Unix, published change files have mode 0600. Change the mode after
  publication if other users need access. A new database follows the
  process umask instead.

## What opening checks

`open` checks the metadata and the block table's primary key. It refuses
databases with triggers or extra unique indexes on the block table.
These can rewrite edits or make unrelated prefixes conflict.
Point reads and edits check only the blocks they fetch. `open_checked`
and every completed scan or comparison also check each block, strictly
increasing block order and the total count. These checks find damage.
They do not authenticate a file from an untrusted source.

## Applying a change file

A change file names no base set. A valid checksum does not show that the
file belongs to the store you have. With the `change-files` feature:

1. Establish the base through a trusted channel. Agree on the identity
   of the database and its contents, for example with a digest of the
   ordered keys. A generation number alone identifies neither.
2. Copy the file to a private, stable path. Do not modify it until the
   replay ends.
3. Preflight the copy. Compare its `domain` with the store's, then run
   `scan_with_limit` with a callback that does nothing. Limit it to the
   number of changes you will accept.
4. Open a fresh handle with no pending edits, using `open_checked`. Set
   `max_changes` to at least the number of records from step 3, so the
   replay fits in one transaction.
5. Scan the copy again and `assign` each event. Every assignment must
   return `true`. `false` means that the base is wrong.
6. Events are provisional until the scan returns success, because the
   count and checksum come last. Only then, and only if the record count
   matches step 3, call `sync` once.

On any error before `sync`, drop the handle without syncing. This
abandons the partial replay. If `sync` itself fails, the commit might
still have succeeded. Reopen and check the generation.

```rust,ignore
let limit = u64::from(options.max_changes);
let file = ChangeFile::open(&copy, max_bytes)?;
if file.domain() != expected_domain {
    return Err("wrong domain".into());
}
let records = file.scan_with_limit(limit, |_, _| Ok(()))?;

let mut db = Store::open_checked(&path, options, base_generation)?;
if db.domain() != expected_domain {
    return Err("wrong domain".into());
}
let replayed = ChangeFile::open(&copy, max_bytes)?.scan_with_limit(limit, |key, change| {
    match db.assign(key, change == Change::Added) {
        Ok(true) => Ok(()),
        Ok(false) => Err(io::Error::other("wrong base")),
        Err(e) => Err(io::Error::other(e)),
    }
})?;
if replayed != records {
    return Err("change file was modified".into());
}
db.sync()?;
```

## Optional features

- `change-files` enables checked differences, capped streaming to
  `std::io::Write` and no-overwrite file publication. A failed stream
  can already have emitted bytes. Discard it on any error.
- `snapshots` enables the in-memory snapshot codec in `sultanset`.
- `parallel` enables caller-managed prefix sorting for batches.
- `metrics` exposes diagnostic counters and experiment controls.

See the [project guide](https://github.com/xtheorem/sultanset) for
limits, examples and performance experiments. Licensed under MIT OR Apache-2.0.
