# Working with SultanSet in Rust

Run the commands from the repository root. For a first program, see
[the quick start](../../README.md#start-with-020). For an unpacked
source ZIP, follow [the source guide](../../RELEASE.md) instead.

[Adaptive imports](#try-adaptive-selection) · [Queries and algebra](#try-the-in-memory-library) ·
[Snapshots](#pack-and-restore-a-set) · [Disk storage](store.md) ·
[Mutable sets and widening](evolution.md) ·
[Release checks](#build-the-source-and-crate-archives)

Run the [1,024-bit flag example](../../crates/sultanset/examples/flags.rs)
with just Cargo. It checks the match count and the complete ordered inventory.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example flags
```

## Portable Roaring

Enable the `roaring` feature on `sultanset` to import or export one
[portable bitmap](https://github.com/RoaringBitmap/RoaringFormatSpec).
Choose the width from the producer's contract. There is no SultanSet header.

```rust
use sultanset::{AdaptiveSet, Domain, roaring};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ids = AdaptiveSet::from_u64(Domain::new(64)?, [2, 7, u64::MAX])?;
    let wire = roaring::encode64(&ids, 100_000, 1 << 20)?;
    let restored = roaring::decode64(&wire, 100_000, 1 << 20)?;
    assert!(restored.iter().eq(ids.iter()));
    Ok(())
}
```

For a membership check or overlap count, borrow the portable bytes.
Keep the view open across queries to pay validation once.

```rust
use sultanset::roaring::{self, View32};

fn overlap(left: &[u8], right: &[u8]) -> Result<u64, roaring::Error> {
    let a = View32::new(left, 10_000_000, 64 << 20)?;
    let b = View32::new(right, 10_000_000, 64 << 20)?;
    Ok(a.intersection_count(&b))
}
```

The limits apply per operand. A `View32` needs no heap allocation.
`View64` builds a directory of at most 24 bytes per high 32-bit bucket.
Both expose `cardinality()`, `contains(key)` and `intersection_count`
against a view of the same width. Decode for iteration, rank or conversion.
Use `OwnedView32` or `OwnedView64` to move a vector or shared slice into
the view. Custom `StableBytes` implementations must always expose identical
bytes after validation, including after a move. Prefer a standard owner.

Use `decode32` and `encode32` for 32-bit files. Call `prepare32()?` on
the decoded inventory to build a reusable intersection index. For another
library's native slice API, `to_sorted_u32(limit)?` exports a 32-bit
inventory without an intermediate byte buffer. Only the
full unsigned domain of each width can round-trip. The format cannot
carry a clipped length, symbolic rule or adaptive layout. The limits are
members and wire bytes, in that order. Plan for 4 or 8 bytes per expanded
key plus layout and output buffers. Cap file reads separately. Portable
data has no SultanSet checksum. A successful import validates the format
and cannot establish the origin or integrity of a file.

## Try adaptive selection

A finite inventory can share a prefix, leave gaps between its changing
bits or contain a dense region with just a few unusual addresses.
[AdaptiveSet](../../crates/sultanset/src/adaptive.rs) compares six ways to store
sorted keys, keeps the original domain and explains the choice.
Its objective is space. Discovery can increase construction time and
compressed queries can run more slowly. Use `AdaptiveSet::try_import` to retain the original input on
failure. The ordinary constructors keep their existing behavior.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example adaptive
```

The [example](../../crates/sultanset/examples/adaptive.rs) prices the live input
and the result separately, counts a symbolic intersection without expanding
the rule, reads a bounded range and makes a separately editable copy.

## Try the in-memory library

The [Rust crate](../../crates/sultanset/src/lib.rs) supports every width from
1 through 1,024 bits. Declare a width and optionally a length L to limit
addresses to `[0,L)`. Build a set from integers, fixed-width big-endian
keys or a rule. All paths answer membership and return an exact count.
The full 1,024-bit universe has a 1,025-bit count.

The [inventory example](../../crates/sultanset/examples/inventory.rs) imports
`[9,7,8,9,999]` into a domain of length 1,000. It finds two runs,
`[7,10)` and `[999,1000)`. If only odd keys are allowed, 8 is rejected
and 497 allowed keys are absent. It repeats the operation with 1,024-bit
keys and a rule describing 2^512 members.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example inventory
```

Use `members` or `runs` to stream a half-open window in numeric order.
Stop by dropping the iterator. Use `collect_members` with a key limit
when you need a complete list. It returns `Error::OutputLimit` if the
answer would exceed the limit.

The [algebra example](../../crates/sultanset/examples/algebra.rs) changes two
permissions and finds the affected inventory. It then intersects two
1,024-bit rules, selects the first of 2^511 matches, removes that key
and restores it.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example algebra
```

- `insert`, `remove` and `assign` report whether membership changed.
  `toggle` returns the new value. Use `assign_u64` for ordinary integers.
- `union`, `intersection`, `difference` and `symmetric_difference` return
  new sets. Both operands must have the same width and length.
  `complement` returns a new set within that length. `invert` edits in place.
- `rank(t)` counts members below t. `range_count(lo..hi)` counts a
  half-open window. `select(i)` returns the zero-based ith member in
  numeric order or `None`. Use `to_packed(limit)` to materialize at most
  that many keys as an independent list.
- For sorted bytes, `Set::from_sorted_bytes(domain, bytes)` takes over
  a `Vec<u8>` of consecutive big-endian keys, each `domain.byte_len()`
  bytes long. It checks strict order, padding and the declared length.
  Use `Set::packed` for unordered keys or duplicates.
- `intersection_count` counts shared members without constructing a
  result list. For ordinary packed inputs, it can skip irrelevant ranges
  when keys cluster, then merge or search
  according to the remaining list sizes. For integer callers,
  `from_sorted_u64` checks strict order and `to_u64_vec(limit)` returns
  an ordered vector or an error if any key exceeds 64 bits or the
  member limit would be exceeded. Use `from_u64` for unsorted input.

By default, [batch counts](inventory.md#count-many-intersections) run serially. Large unsorted 128-byte keys may use up to 16 sorting workers
including the caller. Use `sort_bytes_with_max_workers` or
`KeyBuffer::finish_with_max_workers` with `NonZeroUsize::MIN` for a serial sort.

Run the [membership example](../../crates/sultanset/src/main.rs) from the repository root.
It checks a 1,024-bit address against a two-member list stored two ways
and against all 2^512 addresses with equal halves.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml
cargo test --locked --release --manifest-path crates/sultanset/Cargo.toml
```

Natural-order diagrams follow one subgraph per prefix during ordered
traversal. Other orders can require scanning the graph at each prefix.
List diagram construction and symbolic combinations limit output to one
million nodes. Combinations can return `Error::Capacity` even for a small
result if more than one million distinct unresolved pairs are reachable.
Algebra starts with a shared bit order when available. For different
orders it can rebuild simple rules or try bounded conversions. Large
natural-order results can switch to paired order for a substantial size
saving. Reordering itself can reach a work limit. Equal halves stay compact
when matching bits are adjacent.

## Pack and restore a set

The opt-in `snapshots` feature saves a set without listing every
member. The [file example](../../crates/sultanset/examples/snapshot.rs)
starts with all 1,024-bit keys whose halves match, then adds key 1.
The resulting **20-byte** file describes 2^512 + 1 members. Both ends
already know how to evaluate the rule. Use a new filename for each write.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --features snapshots --example snapshot -- write example.ssnp
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --features snapshots --example snapshot -- read example.ssnp
```

Use [`snapshot::encode` and `snapshot::decode`](../../crates/sultanset/src/snapshot.rs)
with `Limits`. Bound the file read too. The decoder checks the checksum,
structure and resource limits, then returns an independent editable set.
CRC-32 detects accidental damage and cannot authenticate a sender.
Version 0.2.0 writes and reads snapshot v2. It preserves the order of
combined diagrams and rejects v1 snapshots. Keep the original data
while this experimental format evolves.

## Build the source and crate archives

To build the source ZIP and both Cargo archives from a committed checkout,
use Python 3.12+, stable Rust, Git and a C compiler. The build checks the
extracted packages in separate consumer projects and runs the release tests.

```sh
cargo fetch --locked --manifest-path crates/sultanset-store/Cargo.toml
python tools/release.py
```

The [release tool](../../tools/release.py) writes the verified artifacts and
SHA-256 checksums under `target/dist/`. It performs no upload. Rebuilding
the same revision checks any existing output byte for byte and refuses
to overwrite differences. Use the same Cargo, Python and compression
toolchains when checking reproducibility.

For a local pre-commit check, `python tools/release.py --review-tree TREE`
accepts a full Git tree ID and verifies only those frozen sources. The
result is a review build. For final distribution from a clean checkout
use `python tools/release.py --require-tag`. It refuses a missing release
tag or a tag that resolves to another commit. Neither command changes tags.
## A first experiment

Take all 24-bit addresses whose left and right halves match. There are
16,777,216 possible addresses and 4,096 members. One decision diagram
took 380 bytes to describe them. Reading the same bits in a different
order took 122,870 bytes. The set never changed.

Run the [Rust example](../../experiments/virtual-bitmap/src/main.rs) from the
repository root with Rust and Cargo installed.

```sh
cargo run --locked --release --manifest-path experiments/virtual-bitmap/Cargo.toml
```

This example uses an existing decision diagram library. See the [design and evidence guide](../evidence.md) for the scope of the results.
