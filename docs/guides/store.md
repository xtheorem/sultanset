# Edit a set on disk

Run these commands from the repository root. Start with the
[store contract](../../crates/sultanset-store/README.md) for supported
filesystems, recovery and safe replay of a complete change file.
For in-memory sets see the [Rust guide](rust.md).

[Counts](#count-matches-without-exporting-the-store) · [Comparisons](#compare-two-open-stores) ·
[Streaming edits](#stream-additions-and-removals) · [Transfer budgets](#check-a-transfer-budget-before-writing) ·
[Batch edits](#apply-several-edits-at-once)

The separate [Rust store](../../crates/sultanset-store/src/lib.rs) holds
explicit 1–1,024-bit keys in a local SQLite database. One handle has
exclusive access. The [example](../../crates/sultanset-store/examples/edit.rs)
commits four keys, checks an intersection before and after abandoning
a removal, checks the recovered generation and makes a portable copy.
Pass a new filename. Database and change output paths must end in a
filename without a trailing separator. Reserve the suffixes `-wal`,
`-shm` and `-journal` in every letter case for SQLite. Opening one database
can otherwise delete an unrelated file that looks like its recovery log.

```sh
cargo run --locked --release --manifest-path crates/sultanset-store/Cargo.toml --features snapshots --example edit -- inventory.db
```

- `assign` makes a change visible immediately. `sync` commits the batch
  and returns its generation. Drop abandons pending edits. On `BatchFull`,
  sync and retry the key. After a storage failure, drop and reopen to
  determine which generation survived.
- A read can pay for an earlier edit. If `contains_bytes` switches away
  from a dirty cached block, the store writes that block inside the open
  transaction before reading the next one. Only `sync` commits the batch.
  To keep pending writes out of a read phase, sync first when that commit
  boundary is appropriate. Reads can still require disk I/O.
- `open_checked` accepts a minimum generation from the caller and scans
  all blocks. Ordinary `open` checks blocks as they are read. Keep the
  database and SQLite log together on a local filesystem. Creation
  prepares a private database beside the destination, closes it and
  publishes without replacing an existing path. Use a trusted directory.
  If the final open fails, inspect the destination before retrying.
  A crash can leave a temporary directory or lose an unsynced name.
- Use `scan` for ordered streaming. `to_packed(limit)` makes an in-memory
  copy of the current view, including unsynced changes, for algebra or
  snapshot export. It fills one packed key buffer.
  Allow `member count × domain.byte_len()` bytes for keys plus block,
  database and runtime overhead. The limit counts members.
- Both paths borrow SQLite row bytes
  while validating each block. `scan` reuses a key buffer within a
  block. Copy a key inside the callback if you need to keep it.

SQLite can reuse freed pages after removals. A closed database may
remain large even when empty. The working format is experimental.
Keep the original data.

## Count matches without exporting the store

For a resident plain packed `Set` with the same width and declared
length, both methods include unsynced edits and return an exact `Count`.

```rust
let wanted = Set::from_u64(db.domain(), &[8, 9, 10])?;
let matches = db.intersection_count(&wanted)?;
```

- `intersection_count` reads and validates every block and checks the
  total count, even if the resident set is empty.
- `intersection_count_by_probe` checks the requested keys using the
  store's block cache. It can save work for a short list in a large
  store. It leaves unrelated blocks and the aggregate count unchecked.

For a rule or complement, convert explicitly with `to_packed(limit)`
only if the resident result fits. `Set::packed_keys()` borrows ordered
members of a plain packed set. Other representations return
`Error::ExpectedPacked`. For repeated queries against an unchanged
store, compare the cost of keeping a packed copy.

## Compare two open stores

To count changes from `old` to `new`, make one comparison and reuse it.

```rust
let changes = old.compare(&mut new)?;
let removed = changes.left_only_count();
let added = changes.right_only_count();
let unchanged = changes.intersection_count();
let only_additions_or_equal = changes.left_is_subset();
```

The [comparison](../../crates/sultanset-store/src/comparison.rs) keeps three
counts. It also gives both input counts, union and symmetric difference
counts, containment in the other direction, equality and disjointness.
Every answer describes the same pass, even after later edits. Counts
remain exact when a union exceeds `u64::MAX`. No member lists are built.
For the intersection alone, use the same checked merge directly.

```rust
let matches = left.intersection_count_with_store(&mut right)?;
```

Both stores must have the same address width and declared length.
The [two-store merge](../../crates/sultanset-store/src/intersection.rs)
includes pending edits and validates every block and both totals before
returning a count. It works even when neither input fits an export limit.
Each store keeps its own transaction. The query commits neither one.
On a storage error, `generation()` returns `Error::Reopen` on the failing
handle. You can still sync the other handle independently.

For repeated counts on unchanged data, retaining packed copies
can save time when many blocks contain only one key. Refresh copies
after edits.

## Stream additions and removals

Use [`scan_changes`](../../crates/sultanset-store/src/comparison.rs) to get
the changed keys and the comparison together. This example keeps just
the first ten changes for inspection.

```rust
let mut sample = Vec::new();
let summary = old.scan_changes(&mut new, |key, change| {
    if sample.len() < 10 {
        sample.push((key.to_vec(), change));
    }
})?;
let total = summary.symmetric_difference_count();
```

Each key appears once, in ascending numeric order. `Change::Added` means
present only in `new`. `Change::Removed` means present only in `old`.
The callback borrows the big-endian key. Copy it only if you need to
keep it. The scan includes pending edits and checks both stores to the end.

**Stage output until the scan succeeds.** Even the last callback can
precede a validation failure. Discard staged output on error. A callback
that panics and unwinds leaves both stores requiring reopen. Use `compare`
when you need only counts.

## Stop a scan or publish a change file

Use [`try_scan_changes`](../../crates/sultanset-store/src/comparison.rs) for a
fallible consumer. For example, stop at the first difference and carry the
key and direction out of the callback.

```rust
use sultanset_store::ScanError;

let first = match old.try_scan_changes(&mut new, |key, change| Err((key.to_vec(), change))) {
    Err(ScanError::Consumer(event)) => Some(event),
    Err(ScanError::Store(error)) => return Err(error),
    Ok(_) => None,
};
```

Stopping leaves both handles usable. Pending edits remain uncommitted.
Only `Ok(summary)` certifies that both scans reached the end. Use
`scan_changes` when you need validation even after collecting a sample.

Enable `change-files` in `sultanset-store` for bounded local export and
verification. The limit below is 16 MiB including the header and trailer.

```rust
use sultanset_store::ChangeFile;

let limit = 16 * 1024 * 1024;
let path = "inventory.sdc";
let summary = old.publish_changes(&mut new, path, limit)?;
let checked = ChangeFile::open(path, limit)?.verify(&mut old, &mut new)?;
```

Choose a new filename in a trusted local directory. The
[writer](../../crates/sultanset-store/src/change_file.rs) resolves the path
up front and defers temporary file creation
until the buffer spills or the final flush begins. If a budget or
store error stops the scan before then, the writer creates no file.
A missing directory or permission error may therefore surface only
after the scan has read both stores and flushed pending edits inside
their uncommitted transactions.

Successful publication validates both stores, flushes and syncs the
temporary file, then publishes without replacing an existing path.
Output errors, including `FileTooLarge`, return `ScanError::Consumer`.
Cleanup after a spill is best effort.
The directory is not synced. A crash can leave a temporary file or
lose a newly published name. Keep the original stores.

## Publish the smaller change file in one pass

If the receiver accepts **both SDC2 and SDC5**, enable `change-files` and
use `publish_smallest_changes`. It returns the format to tell the receiver
and the same counts as `compare`. The budget includes the header and trailer.

```rust
use sultanset_store::{ChangeFile, ChangeFormat};

let limit = 16 * 1024 * 1024;
let (format, counts) = old.publish_smallest_changes(&mut new, path, limit)?;
let file = match format {
    ChangeFormat::Sdc2 => ChangeFile::open(path, limit)?,
    ChangeFormat::Sdc5 => ChangeFile::open_packed(path, limit)?,
    _ => unreachable!(),
};
file.verify(&mut old, &mut new)?;
```

`publish_smallest_changes` minimizes complete file bytes. Ties use SDC2 through eight bits and SDC5
at higher widths. Publication scans the stores once. The optional
verification above scans them again. Use a fixed writer if the receiver
requires one format or your workload favors its read speed.

## Stream directly to memory or another writer

With `change-files`, use `write_changes` for SDC2, `write_packed_changes`
for SDC5 or `write_smallest_changes` if either encoding is acceptable.

```rust
let mut message = Vec::new();
let (format, counts) = old.write_smallest_changes(&mut new, &mut message, 1 << 20)?;
```

These methods emit one message at the current position without seeking
or staging a file. The cap covers the encoded bytes before downstream
compression. The writer flushes after the checksum. **Discard the message
on any error**, including a failed flush after all bytes were accepted.
The caller owns framing, codec finalization and durability. A vector
retains the entire message. Pass a streaming writer when the recipient
can consume the bytes incrementally.

## Check a transfer budget before writing

With `change-files`, `plan_changes` computes the exact event count and
complete SDC2 through SDC5 file sizes together in one checked pass.
It includes pending edits, skips unchanged blocks and creates no output.
For example, if both endpoints support SDC5 and the limit is 16 MiB,

```rust
use sultanset_store::ChangeFormat;

let plan = old.plan_changes(&mut new)?;
let bytes = plan.publication_bytes(ChangeFormat::Sdc5)?;
if bytes <= 16 * 1024 * 1024 {
    old.publish_packed_changes(&mut new, "shipment.sdc", bytes)?;
}
```

`plan.event_count()` and `plan.bytes(format)` return exact `u128` values.
`publication_bytes` checks the event count and file size against the
writer's `u64` limits. `plan.comparison()` gives the same counts and set
relationships as `compare` without another scan.

Use a plan when you need the sizes or must rule out an over-budget
transfer before staging any bytes. If you only need a capped file, you can
publish directly. Planning before publication reads the stores twice. The plan describes the inputs at planning time.
An edit can change the size before the next commit. Publication always
checks the supplied cap again.

## Read or verify a change file

The [reader](../../crates/sultanset-store/src/change_file/reader.rs) uses up to
64 KiB of buffering. For a standalone scan, open a stable local file and
consume its events in order. This example saves only the first ten.

```rust
let mut sample = Vec::new();
let count = ChangeFile::open(path, limit)?.scan(|key, change| {
    if sample.len() < 10 {
        sample.push((key.to_vec(), change));
    }
    Ok(())
})?;
```

Keep output provisional until success. `open` checks the header and file
size. A complete `scan` also checks key order, domain membership, tags,
the record count and CRC32. `verify` additionally compares every event
with a fresh scan of both stores, including pending edits. Mismatches
and file errors during verification return `ScanError::Consumer`.
Verification never applies changes. Two different store pairs can have
the same changes, so this check cannot establish database identity.

The default format is experimental SDC2.
The count and checksum add 12 bytes to the original layout. CRC32
detects accidental damage and provides no authentication. Use
`ChangeFile::open_v1` explicitly for existing SDC1 files and verify them
against both stores. SDC1 can lose a whole record without a structural
error. `publish_changes_v1` writes the legacy SDC1 format.

## Pack changes by block

For many changes under the same high bits, use
experimental SDC3.
It writes each changed block's aligned key once. It stores up to 511
changes as tagged slots and uses two bitmaps for 512 through 4,096.
A standalone scan reconstructs the same ordered events and checks each
block before its first callback. Publication and verification operate
directly on blocks
without rebuilding every key.

```rust
old.publish_compact_changes(&mut new, path, limit)?;
let checked = ChangeFile::open_compact(path, limit)?.verify(&mut old, &mut new)?;
```

For imports, purges or other changes that go mostly in one direction,
experimental SDC4
uses a single bitmap for a block with at least 256 additions and no
removals, or vice versa. Unchanged members do not influence the choice.
Mixed blocks use the same payloads as SDC3.

```rust
old.publish_directional_changes(&mut new, path, limit)?;
let checked = ChangeFile::open_directional(path, limit)?.verify(&mut old, &mut new)?;
```

For an unpredictable mix of isolated and clustered changes, try
experimental SDC5.
An isolated change takes one tag and one full key, exactly as in SDC2.
Larger groups put the count in the unused low bits of the block prefix
and keep the SDC4 payload.

```rust
old.publish_packed_changes(&mut new, path, limit)?;
let checked = ChangeFile::open_packed(path, limit)?.verify(&mut old, &mut new)?;
```

At widths from 17 through 1,024 bits, SDC5 always fits in the smaller
of the SDC2 and SDC4 file sizes for the same changes. Through eight bits
it costs two extra bytes over SDC2 for two or more changes. At 9 through
16 bits each block with exactly two changes costs one extra byte.
Size alone does not predict read speed. SDC2 remains the default.

Choose the matching reader explicitly. The same publication, checksum
and verification rules apply to all three grouped formats.

## Limit the number of changes read

A small file can expand to many events. To bound callback work separately
from file bytes, use `scan_with_limit` with any version.

```rust
let file = ChangeFile::open_packed(path, 1_048_576)?;
let count = file.scan_with_limit(10_000, |key, change| {
    // Consume at most 10,000 events. Keep results provisional until success.
    Ok(())
})?;
```

If the file exceeds the event budget, the scan returns
`io::ErrorKind::FileTooLarge`. Flat readers check the number of records
before the first callback. Grouped readers stop before the first block
that would exceed the budget, so earlier callbacks may already have run.
A successful scan still checks the entire file. For early cancellation
at an exact position, return an error from the callback.

## Apply several edits at once

Use `assign_batch` with a slice of `(key_bytes, present)` pairs. It checks
all keys, groups edits by address and keeps the last value for each key.
It returns the number of distinct keys whose membership changed. Several
calls can share one `sync`. In the [bulk example](../../crates/sultanset-store/examples/bulk.rs),
adding and then removing 9,999 cancels out, and a repeated addition of
7 counts once. The first sync commits 7, 8 and 9 together.

```sh
cargo run --locked --release --manifest-path crates/sultanset-store/Cargo.toml --example bulk
```

`Options::max_changes` must be positive. It bounds the input pairs per call
and the changes allowed before sync. On `BatchTooLarge`, split the
input in its original order. On `BatchFull`, sync and retry the entire
call. Both errors and invalid keys leave the visible set unchanged.
Use `assign` when you need to observe every intermediate change.
## Experiment with parallel preparation

The default `assign_batch` stays single-threaded. Enabling `parallel`
in the store crate adds [`with_prefix_workers`](../../crates/sultanset-store/src/parallel.rs)
and `Store::assign_partitioned`. Reuse one team across a sequence of
calls. Workers order indices for disjoint address prefixes. The caller
still decides when to sync and remains the only database writer.
One worker runs the same partitioning algorithm on the caller.
If fewer than two prefixes need sorting, the caller skips dispatch.
Submissions from a Rayon worker also sort locally. This prevents
other tasks in the caller's pool from re-entering a locked writer.

Run the [example in the API documentation](../../crates/sultanset-store/src/parallel.rs)
with the following command.

```sh
cargo test --locked --release --features parallel --doc --manifest-path crates/sultanset-store/Cargo.toml
```

Use ordinary `assign_batch` for small calls.
