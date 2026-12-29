# Batch input and snapshot exchange

Declare the universe once. For 1,024-bit keys, each input record is 128
bytes in unsigned big-endian order. An input with repeats represents each
distinct key once. The following programs exchange one file.

## Rust

Enable the `snapshots` feature. When the input belongs to the caller, use
`Set::packed(d, &rows)`. When it can be consumed, transfer the vector.

```rust
use sultanset::{Domain, Set, snapshot::{self, Limits}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let d = Domain::new(1024)?;
    let mut seven = [0u8; 128];
    seven[127] = 7;
    let rows = vec![[255; 128], seven, seven];
    let mut ids = Set::from_arrays(d, rows)?;
    ids.assign_batch(seven.to_vec(), false, 4096)?;
    snapshot::save_new(&ids, "ids.ssnp", Limits::default())?;
    Ok(())
}
```

The array length provides a compile-time stride. The runtime domain still
checks width, high padding and clipped length. Each `assign_batch` applies
one membership value to all supplied keys or leaves the set unchanged.
Group edits together. Each merge can copy the existing set. The last
argument bounds the input length in bytes before deduplication.

## Python

```python
from sultanset import Set

ids = Set.load("ids.ssnp")
assert list(ids) == [(1 << 1024) - 1]
ids.save("copy.ssnp")
```

With many draws already encoded, use `Set.from_bytes(data, width=1024)`
to avoid allocating a Python integer per key. Use the [Python builder](../../bindings/python/README.md#batches-and-snapshots)
for successive integer batches.

For a sorted buffer, inspect what the selector actually considered.

```python
from sultanset import Set

data = b"".join(i.to_bytes(128, "big") for i in range(256))
stock, offers = Set.from_sorted_bytes_explained(data, width=1024)
print(stock.layout, offers[stock.layout])
control = Set.from_sorted_bytes(data, width=1024, layout="packed")
assert stock == control
```

Each entry reports logical bytes when available and a decision such as
`Selected`, `Larger` or `PeakLimit`. These costs exclude allocator overhead
and query time. Set `max_bytes` to constrain the import buffers.

## Search by region

Here a sensor logs every 123rd address except those missed on a periodic
outage. A local bitmap can mark the occupied steps. The importer checks
the actual addresses and chooses among all seven offers.

```rust
use sultanset::{AdaptiveSet, Domain, adaptive::{Options, Search}};

fn main() -> Result<(), sultanset::Error> {
    let bytes = (0..10_000u64).filter(|i| i % 11 != 1)
        .flat_map(|i| (7 + 123*i).to_be_bytes()).collect();
    let opts = Options { search: Search::Regions, ..Default::default() };
    let stock = AdaptiveSet::from_sorted_bytes(Domain::new(64)?, bytes, opts)?;
    assert!(stock.contains_u64(7)?);
    assert!(!stock.contains_u64(130)?);
    Ok(())
}
```

```python
from sultanset import Set

data = b"".join((7 + 123*i).to_bytes(8, "big")
                for i in range(10_000) if i % 11 != 1)
stock, offers = Set.from_sorted_bytes_explained(data, width=64, search="regions")
assert 7 in stock and 130 not in stock
print(stock.layout, offers["regional"])
```

The regional offer includes each first key and directory entry. It can
save memory while adding a directory lookup to queries. Compare both
paths on representative queries before choosing a search policy. Saving
preserves the members and domain. Reopening restores packed keys.

## Read raw keys in chunks

For a stream of fixed-width big-endian keys, let Rust accumulate the only
full input buffer. Both examples accept arbitrary chunk boundaries,
including a split inside a key. They read raw keys without a file header.

```rust
use std::io::Read;
use sultanset::{AdaptiveSet, Domain, KeyBuffer};

fn read_ids(mut input: impl Read) -> Result<AdaptiveSet, Box<dyn std::error::Error>> {
    let d = Domain::new(1024)?;
    let mut keys = KeyBuffer::with_count(d, 10_000_000)?;
    let mut block = vec![0; 1 << 20];
    loop {
        let n = input.read(&mut block)?;
        if n == 0 { break; }
        keys.push(&block[..n])?;
    }
    Ok(AdaptiveSet::from_sorted(d, keys.finish()?)?)
}
```

```python
from sultanset import Set

def read_ids(source):
    chunks = iter(lambda: source.read(1 << 20), b"")
    return Set.from_byte_chunks(chunks, width=1024, count=10_000_000)
```

Count input records before deduplication. A known count reserves space up
front and rejects a short or overlong stream. For unknown counts, use
`KeyBuffer::new(d)` or omit Python's `count`. Only supply a trusted count.
For 1,024-bit keys, ten million records need 1,280,000,000 bytes before
deduplication. They sort in place. Other strides and adaptive conversion
can require additional workspace. Keep the producer lazy to avoid retaining
all the chunks. If Rust already owns one contiguous vector of packed bytes,
use `Domain::sort_bytes` to reuse that allocation.

The [walkthrough](inspect.md) shows how to inspect the selected layout
and reopen compressed inventories in Rust and Python.

For unsorted 128-byte keys the sorter can split the work across up to
16 threads, including the caller. Fewer than 131,072 records stay serial.
The ceiling also depends on available hardware and how many buckets hold
substantial work. To fit a larger job scheduler, pass `max_workers=1` to
Python's `Set`, `from_bytes` or `from_byte_chunks`. In Rust pass
`std::num::NonZeroUsize::MIN` to `keys.finish_with_max_workers(...)`
or as the second argument to `d.sort_bytes_with_max_workers(bytes, ...)`.
Any positive cap is allowed. The cap applies to sorting only.

## Combine two inventories

For finite adaptive inputs, Rust's `a.intersection(&b)?`, `a.union(&b)?`,
`a.difference(&b)?` and `a.symmetric_difference(&b)?` correspond to
Python's `a & b`, `a | b`, `a - b` and `a ^ b`. The merge needs only
one current key per compressed input. The result holds full-width keys.
An intersection of two long progressions can itself be long. Use
`intersection_count` when you only need the size. For two regional
layouts, compatible progressions can count by their spacing alone.

## Count many intersections

Give each inventory a position and request pairs by position. The result
has one count per pair, including repeats. Each pair must agree on width
and length. Independent pairs may use different domains.

```rust
use sultanset::{AdaptiveSet, Domain, execution::batch_intersection_counts};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let d = Domain::new(1024)?;
    let a = AdaptiveSet::from_u64(d, [1, 2, 3])?;
    let b = AdaptiveSet::from_u64(d, [2, 3, 4])?;
    let jobs = [(0, 1), (1, 1), (1, 0)];
    let out = batch_intersection_counts(&[a, b], &jobs, Default::default())?;
    assert_eq!(out.counts, [2.into(), 3.into(), 2.into()]);
    println!("Workers used: {}", out.report.workers_used);
    Ok(())
}
```

```python
from sultanset import Set

a = Set([1, 2, 3], width=1024)
b = Set([2, 3, 4], width=1024)
jobs = [(0, 1), (1, 1), (1, 0)]
assert Set.intersection_counts([a, b], jobs, max_workers=4) == [2, 3, 2]
```

Both APIs check pairs up front. Keep batches bounded because input pairs
and output counts occupy memory together. The default is serial for every
batch. Use Rust `BatchOptions::new().with_workers(Workers::AutoMax(4))`
or Python `max_workers=4` for up to four workers on eligible jobs.
Python releases the GIL for the counts and uses serial execution
when a general set is present, including a restored snapshot or a symbolic
rule. Rust also provides a [reusable executor](../../crates/sultanset/src/execution.rs)
with optional 32-bit indexes. Charge index construction to the workload.

## What survives the trip

SSNP v2 preserves membership, domain and supported symbolic descriptions.
Rust's `snapshot::save_new` and `snapshot::save_adaptive_new` and Python's
`Set.save` check the frame limits before creating a file. They stream
the output in roughly 64 KiB chunks and sync the file. Rust's
`snapshot::encode` and `snapshot::encode_adaptive` return the same bytes
in memory. List diagrams may need a temporary packed copy. Packed input
is borrowed. Other layouts are scanned twice, reconstructing one key at a
time. The reader restores finite inventories as packed sets. Rust
`snapshot::load(path, limits)` and Python `Set.load(path)` stream regular files
through at most 64 KiB of input scratch. Rust `snapshot::decode_from(reader,
len, limits)` reads one frame from a reader. Pass its exact byte length
and a mutable reference to keep reading later frames. The stream decoder
can allocate the expanded keys and rebuild diagrams before it sees the
checksum. It returns a set only after verification. Keep the file and
its directory under your control and unchanged during the read.

For bytes already in memory, use `snapshot::decode` for indexed queries
or `snapshot::InventoryView::new`
to validate a plain inventory in borrowed bytes. The view scans all rows
once to validate, then scans up to the requested key for each lookup.
It refuses complements and symbolic frames. The caller must keep the
backing bytes immutable. No library file mapping is required.

The default wire and expanded-key limits are 64 MiB each. A small file
can exceed the expanded limit. Bound file reads before calling the Rust
decoder. The CRC catches accidental damage and provides no authentication.
Use trusted paths. Create a fresh file for each run. A failed write may
leave a partial file and the parent directory is not synced. For recoverable
edits, use the [store](store.md). This experimental format has no promise
of future compatibility.

For a checked exchange in both directions see the
[acceptance run](../../experiments/acceptance/README.md).
