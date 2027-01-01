# SultanSet for Python

SultanSet stores exact integer sets over a declared domain. The immutable
`Set` supports algebra and snapshots. Use `MutableSet` for ongoing edits.
The Rust core picks storage on ordinary immutable import. A key must be in
`[0, length)`. A membership probe outside that domain raises `ValueError`.
Widths range from 1 to 1,024 bits. Length defaults to two to the power
of the width and may be zero.

## Installation

Before 0.2.0 is published, or if no wheel matches your platform,
[build from the full repository](https://github.com/xtheorem/sultanset/tree/main/bindings/python#build-from-the-full-repository).
Source builds require CPython 3.11 or newer and Rust.

The 0.2.0 wheel matrix targets CPython 3.11–3.14 on Windows x64,
macOS ARM64 (Apple silicon) and Linux x86-64 and ARM64 with glibc.
Check the Linux wheel tag for the minimum glibc version. For example,
`manylinux_2_34_x86_64` requires glibc 2.34 or newer on x86-64.
The matrix excludes Intel Macs and musl Linux.

Once 0.2.0 is available on PyPI, install a matching wheel in a fresh
virtual environment with
`python -m pip install --only-binary=:all: sultanset==0.2.0`.

## First set

```python
from sultanset import Set

ids = Set([7, 2, 7], width=4, length=10)
assert list(ids) == [2, 7]
assert 7 in ids and ids.count_below(7) == 1
assert ids.select(1) == 7 and ids.select(2) is None
assert ids.members(2, 7, limit=1) == [2]
assert ids.contains_integers([7, 3, 7]) == [True, False, True]
assert len(~ids) == 8
assert ids.intersection_count(Set([2, 3], width=4, length=10)) == 1

rule = Set.odd_parity(width=1024)
assert rule.cardinality() == 2**1023
assert rule.first(4) == [1, 2, 4, 7]
```

`odd_parity` means an odd number of one bits. Use `cardinality()` for
the exact count. Python's `len` raises `OverflowError` above
`sys.maxsize`. Truth testing works independently. Rank excludes the
endpoint, which may equal the domain length. Select starts at zero.
Use `range_count(start, stop)` for the count in a half-open window.
`Set.full` accepts every key in the domain. `Set.equal_halves` requires
an even width. `Set.bit(i, width=w)` selects keys with bit i set, counting
from zero at the most significant live bit. For odd integers use i = w − 1.

## Inspect and tune

Run `python bindings/python/labs.py` from a source checkout with the
extension installed. The two logs have identical pair counts. Ask a
new question about three switches and compare the retained bytes.

```python
from sultanset import Set

ids = Set(range(0, 12288, 3), width=1024)
compact = ids.optimize()  # search for smaller storage
lookup = compact.optimize(for_="membership", max_bytes=4 << 20)
info = compact.explain()
print(info["strategy"], info["retained_bytes"], info["packed_bytes"])
assert lookup.range_count(30, 60) == 10
assert compact == lookup == ids
```

`explain()` describes the current layout. It does not rerun selection.
`packed_bytes` is the hypothetical size of one full-width key per member.
The optional membership policy can spend extra memory on a bitmap.
Measure repeated probes against conversion time. `optimize` returns a new
immutable set and can share the old buffers. Its budget counts the live
input, any full-width conversion keys and result buffers. A tight budget
can leave the layout unchanged. Plain loaded lists and packed results
require a copy. Rules and complements are refused.

## Set a hard limit on live keys

```python
from sultanset import FixedSet

active = FixedSet(width=1024, capacity=64)
active.add(2**1000)
active.add(17)
assert 17 in active
saved = active.freeze()        # independent packed Set
active.clear()                 # reuse the buffer
assert list(saved) == [17, 2**1000]
```

The Rust buffer has 64 slots of 128 bytes each. A duplicate still succeeds
when full. Adding a different key then raises `OverflowError` without
changing the set. `discard` frees a slot and `clear` leaves the old bytes
in storage. Python conversions, exceptions and the copy made by `freeze`
can allocate. Use `freeze(limit=n)` to bound that copy by member count.
The default `layout="packed"` keeps keys sorted in one buffer. For frequent
middle edits on wide keys try `FixedSet(width=1024, capacity=64, layout="indexed")`.
It reserves four extra bytes per slot to shift slot numbers on edits.
Reads and ordered copies have an extra indirection. For a larger fixed
inventory, try a regional index. It groups slot numbers in sorted blocks
and shares one capacity across all keys.

```python
from sultanset import FixedSet

options = dict(width=128, capacity=4096, layout="regional")
payload = FixedSet.required_bytes(**options)
active = FixedSet([17, 3], **options)
assert list(active.freeze()) == [3, 17]
```

`required_bytes` gives the key and index buffer sizes combined without
reserving space. Budget separately for Python objects, allocator overhead
and export. Fixed layouts never switch automatically. Try `MutableSet`
for large clustered inventories that can grow.

Both classes provide `to_sorted_bytes(limit=n)` for a snapshot of at most
`n` members as concatenated fixed-width, big-endian keys in increasing order.
Keep the domain separately. The result is a new Python `bytes` object.

## Edit and widen an inventory

```python
from sultanset import MutableSet

live = MutableSet(range(6000), width=32)
live.add(2**32 - 1)
live.discard(17)
live.optimize(max_bytes=8192)    # local changes in place
snapshot = live.freeze()         # independent packed Set
wide = snapshot.widen(128)       # same integers in a larger universe
assert 2**32 - 1 in wide and 2**32 not in wide
compact = wide.optimize()        # return a tuned immutable Set
```

Use `update(iterable)` or `difference_update(iterable)` for a batch.
An invalid item rejects the batch. `max_batch_bytes` caps encoded input
per call, including duplicates. Supplying an existing finite `Set`
requires matching width and length. For rules, first request an explicitly
bounded list. Use `freeze(limit=n)` to cap the number of copied keys.

Each occupied window of up to 65,536 addresses starts with a sorted
list. `optimize()` visits every window and returns how many converted
between lists and bitmaps. `explain()` reports current regions, cumulative
conversion counts and buffer bytes. Directory slack and allocator
overhead are excluded. Scattered wide keys can cost more than packed keys.

Manual maintenance is the default. Nonempty lists keep spare capacity
after deletions. Call `live.compact(max_bytes=8192)` to reclaim it without
switching layouts. This returns bytes released from retained buffers.
Use `live.optimize()` to switch layouts and count converted regions.
To try experimental edit-time switching,
use `MutableSet(width=32, optimization="auto", max_conversion_bytes=8192)`.
The budget covers replacement buffers per call. Passing `max_bytes` to
mutable `optimize` or `compact` overrides that budget for one call. Unaffordable
regions are skipped. Neither limit caps ordinary growth or process memory.
Calls are synchronous. Use one caller at a time per mutable set.
Reads that overlap an update can raise `RuntimeError`. Serialize access
or give readers an immutable snapshot before starting an edit.

For deletion-heavy workloads, `MutableSet(width=32, auto_compact_bytes=8192)`
opts into shrinking sparse lists while removing keys. A list above 64
slots can shrink to twice its length when at most a quarter full. The
separate budget covers replacement bytes across one call. Both zero and
`None` disable this policy. Combine it with `optimization="auto"` only if
you want both behaviors. Inspect `compactions` and `compaction_bytes`
in `explain()` for the total count and replacement bytes, including manual
compactions.

`widen(width, length=..., max_bytes=...)` accepts finite inventories.
The target must cover the original width and length, even for empty sets.
Omitting length uses the full target universe. An actual widening budgets
the source buffers, target-width keys and selected layout together.
Rules and complements are refused. A plain inventory from `Set.load` stays
packed until you request a different representation. Opening a view with
`Set.open` builds its optional index without global layout selection.

## Input and costs

- Give the constructor an iterable of integers. Duplicates collapse.
  Values implementing `__index__` work. Booleans, strings and raw byte
  buffers are rejected. Negative keys and endpoints raise `ValueError`.
  The first bad key raises, and input after it is left unread.
- `contains_integers(keys)` checks an iterable of integers and returns
  one boolean per key in input order, preserving duplicates. Each key
  follows the rules of `key in ids`. The first bad key raises and no
  answers are returned. It converts every key before the first lookup,
  holding one `(width + 7) // 8`-byte copy per key. Encoded buffers and
  strings are rejected. Use `contains_many` for those.
- A plain `int` is the fast input for the constructor, `in` and
  `contains_integers`. Up to 128 bits it is read without a temporary
  big integer. Larger values normally use `int.to_bytes`. A batch can
  reuse a shared high prefix. As with `operator.index`, an `int` subclass
  contributes its integer value even if it overrides `__index__`. Other
  indexable objects get one `__index__` call per key. Input size is read only from a
  built-in list or tuple. No other `__len__` is called.
- `Set.from_sorted_bytes(data, width=..., length=...)` accepts immutable
  bytes containing strictly increasing unsigned big-endian keys of
  `(width + 7) // 8` bytes each. Unused high bits must be zero.
  `to_sorted_bytes(limit=n)` reverses the operation. Carry width and
  length separately. This is a key buffer without framing or checksums.
  `contains_many(data)` accepts the same encoding in any order and
  returns one boolean per key, preserving duplicates.
- The default chooses a layout by logical buffer cost among feasible
  offers. Inspect `layout` and `retained_bytes`. The latter measures
  adaptive buffer capacity and is `None` for general results. On ordinary
  and strict imports, force `layout="packed"`, `"projected"`, `"dense"`,
  `"masked_list"`, `"masked_exceptions"`, `"dense_exceptions"` or `"regional"`.
  A policy refusal raises `ImportRefused`, a subclass of `ValueError`.
  Retry with the same bytes. An input iterator can be consumed on failure.
- On the constructor and all raw key importers, use `search="regions"` to try a seventh
  layout for clustered prefixes, runs and strides with gaps. It can use
  up to 64 regions and charges for the directory. Leave `layout` unset
  so smaller alternatives can win. A required layout bypasses the search.
  The other cumulative search levels are `"packed"`, `"span"`, `"masks"`
  and `"exceptions"` (default). These choices price logical storage.
  Extra search work and lookup time are outside that objective.
- The strict import copies the input once into Rust. A too-small input
  cap is checked before copying. `max_bytes` limits simultaneous Rust
  key and layout buffers. Set a practical native-size budget, especially
  for a forced bitmap. Omitting it leaves the large forced bitmap guard
  active. The Python object, sorting, allocator overhead and later
  operations are outside this cap.
  Ordinary imports apply the budget after sorting and deduplication.
  Use `max_workers=1` to keep wide sorting on the calling thread.
- `&`, `|`, `^` and `-` merge two adaptive imports into a new set of
  full-width result keys, keeping the inputs compressed. Mixing with
  a general set or applying `~` can unpack the adaptive input. Prefer
  `intersection_count`, `isdisjoint` and `issubset` for questions.
  Binary operations require identical width and length. Equality across
  domains is false. Equality and algebra on rules can hit diagram limits.
  Sets are unhashable. There is no implicit coercion from built-in sets.
- `issubset`, `<=`, `<`, `>=` and `>` raise `ValueError` for different
  domains before anything else. Sizes then answer where they can: a
  larger set is never a subset, and equal sizes rule out a proper
  subset. Those answers, an empty left side and a set compared with
  itself skip the intersection count, so they cannot hit a diagram
  limit that the count could. Every other comparison still counts.
- Iteration holds the set alive and pages explicit keys in numeric order.
  Rules and complements require `first(n)` or
  `members(start, stop, limit=n)`. The latter returns the entire half-open
  window or raises `OverflowError`. Use small limits. Count checks and
  fallible reservations cannot protect against every process allocation
  failure. Exports can hold Rust and Python copies simultaneously.

## Batches and snapshots

Use `Set.from_bytes(data, width=...)` for unsorted fixed-width big-endian
keys. It copies the bytes once into Rust, sorts and deduplicates. For
strict sorted input, `Set.from_sorted_bytes_explained` returns the set
and a dictionary mapping each candidate layout to its logical byte cost
(or `None` when unavailable) and decision. These costs exclude spare
capacity, Python objects and sorting.

When data arrives in pieces, pass an iterable of immutable `bytes` to
`Set.from_byte_chunks`. For example, read a raw file of ten million 128-byte
big-endian keys without creating a second full input buffer in Python.

```python
from sultanset import Set

with open("keys.bin", "rb") as source:
    chunks = iter(lambda: source.read(1 << 20), b"")
    stock = Set.from_byte_chunks(chunks, width=1024, count=10_000_000)
```

Chunks may split a key. The final key must be complete. The optional
`count` reserves space for exactly that many input keys including repeats.
Omit it for an unknown count. Rust holds all input keys for sorting, so
memory still grows with the input. For SSNP files use `Set.load`.

```python
from sultanset import Builder, Set

batch = Builder(width=1024, max_batch_bytes=4096)
batch.update([7, 2, 7, 1 << 1000])
batch.difference_update([2])
stock = batch.finish()
stock.save("stock.ssnp")
assert Set.load("stock.ssnp") == stock
```

A failed batch leaves earlier edits intact. The limit covers input bytes
per call before deduplication. Consecutive edits of one kind accumulate
until a change of direction or `finish()`. A merge can temporarily hold
the input, a sorting copy, the previous inventory and the result. Batch
similar edits together. Use one caller at a time. Finishing transfers the
packed set and resets the builder. Sorting runs serially by default.
Use `Builder(width=1024, max_workers=4)` to allow up to four workers for
large wide-key sorts.

For repeated queries, use one call per batch. Supply zero-based index pairs
into the inventory list. The result preserves pair order and duplicates.

```python
from sultanset import Set

a = Set([1, 2, 3], width=1024)
b = Set([2, 3, 4], width=1024)
assert Set.intersection_counts([a, b], [(0, 1), (1, 1)]) == [2, 3]
```

Counts run serially by default. Set `max_workers` above one to allow bounded
parallelism. Small batches and batches containing general sets, including
restored snapshots, run serially. Input pairs and output counts are held
in memory together. Every pair must have matching width and length.

SSNP v2 is experimental. Saving streams to a new file and syncs its
contents without buffering the whole frame.
Existing paths are refused. Write failures can leave a partial file.
Loading streams a regular file through a 64 KiB buffer and restores the
domain and membership. Keep the file unchanged during the read. Finite
inventories return packed. A diagram can also require its node table and
graph in memory. The checksum is verified before returning the set.
Override `max_bytes` (wire) and `max_key_bytes` (expanded keys)
on both calls for larger files. Each defaults to 64 MiB. These limits do
not bound process memory. A snapshot is separate from a durable edit log.

For a plain finite inventory, `with Set.open(path) as view:` reads and
validates the encoded file once. Query membership, `cardinality()`,
`count_below`, `range_count`, `select` and bulk membership without
restoring the full list. `max_bytes` defaults to 64 MiB for the file.
`max_index_bytes` defaults to 1 MiB and can be zero to skip checkpoints.
The view reports `encoded_bytes` and `index_bytes`. Closing it releases
its buffers once outstanding calls finish. Use `load` for symbolic files.

## Moving from Python sets and Roaring

Pass a set or an iterable of integer IDs directly to `Set`. Choose
`width=32` for a full unsigned 32-bit bitmap. Use `length` to define a
shorter universe when complement should stop at a specific endpoint.
For example, `Set({1, 7}, width=8, length=10)` has eight missing IDs.
Iteration over explicit keys is sorted. To export to another library,
pass it the ordered keys or use a bounded `members` call. The sorted
byte buffer is distinct from Roaring's serialized format.

## Portable Roaring

For repeated membership or intersection counts, keep the encoded
`bytes` with `RoaringView`. The view validates once and holds a strong
reference. A 64-bit view also stores a directory by high half.

```python
from sultanset import RoaringView, Set

limits = dict(max_members=100_000, max_bytes=1 << 20)
data = Set([1, 4, 8], width=32).to_roaring(**limits)
view = RoaringView(data, width=32, **limits)
assert 4 in view and view.intersection_count(view) == 3
```

Read and write one portable 32-bit bitmap or its unsigned 64-bit extension.
Use the width specified by the producer. SultanSet adds no private header.

```python
from sultanset import Set

ids = Set([2, 7, 2**64 - 1], width=64)
wire = ids.to_roaring(max_members=100_000, max_bytes=1 << 20)
back = Set.from_roaring(wire, width=64, max_members=100_000, max_bytes=1 << 20)
assert back == ids
```

Both limits are required. `max_bytes` here caps the encoded payload.
`max_members` caps expansion, including export of a symbolic result.
Very large bounds saturate at the platform size. Export can reject
impossible sizes before expansion, but the exact size depends on the
keys. Always give a practical member limit even for small byte limits.
A small file can expand into many keys. Allow at least 4 or 8 bytes
per key plus layout and temporary buffers. Bound the input read itself
before passing immutable `bytes`. A limit refusal raises `OverflowError`.
Malformed input and unsupported domains raise `ValueError`. Export
requires the entire unsigned domain of the declared width. Interchange
preserves members, so a round trip can change the encoding and layout.

## Build from the full repository

Use a fresh virtual environment with Rust, a native linker and Python
development headers. The following commands start at the repository root.

```sh
python -m pip install "maturin>=1.12,<2" mypy
maturin develop --release --locked --manifest-path bindings/python/Cargo.toml
python bindings/python/example.py
python -m unittest discover -s bindings/python/tests
python -m mypy --strict bindings/python/example.py
```

`bench.py` times integer input, integer lookups and subset tests. It
compares two built copies of the package from their directories without
installing either. Each build runs twice per round, so the output shows
the same-build spread beside every difference. Use a fresh output path.
All arms share one seed drawn from the system and recorded in the CSV.
Pass `--seed NUMBER` to replay a previous run.

```sh
python -B -s -E bindings/python/bench.py compare old=DIR new=DIR --csv target/python.csv
```

The 0.2.0 binding covers in-memory sets. Disk storage and the specialized
`Prepared32` index are Rust-only. The API may change before 1.0.
License choice is MIT OR Apache-2.0.
