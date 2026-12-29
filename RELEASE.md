# SultanSet 0.2.0

SultanSet stores exact sets over unsigned addresses from one to 1,024 bits.
This Rust release offers an in-memory library and an optional local
disk store. Both use the same address and universe definitions.

## Get started

In a Git checkout, run
`cargo run --locked --manifest-path crates/sultanset/Cargo.toml --example labs`.
The workspace commands below apply only to the generated source ZIP.
Each crate in Git has its own manifest and lockfile.

Unzip the source bundle. From its top directory, with stable Rust 1.89+
and a C compiler for the bundled SQLite library, run

```sh
cargo run --locked -p sultanset --example adaptive
cargo run --locked -p sultanset --example inventory
cargo run --locked -p sultanset-store --example bulk
cargo test --locked --release --workspace --all-features
```

The first build needs access to the locked third-party dependencies
or a populated Cargo cache. To use just the in-memory library, Rust
1.88 suffices. Run that example with the core manifest in the repository
if your Cargo toolchain cannot load the store.

For your own application, place the extracted `sultanset-0.2.0` folder
next to your application's `Cargo.toml`. Add the following dependencies,
omitting the store if you only need memory. Both feature lists are optional.

```toml
[dependencies]
sultanset = { path = "sultanset-0.2.0/crates/sultanset", features = ["snapshots"] }
sultanset-store = { path = "sultanset-0.2.0/crates/sultanset-store", features = ["change-files"] }
```

```rust
use sultanset::{AdaptiveSet, Domain, Error, Rule, Set};

fn main() -> Result<(), Error> {
    let d = Domain::with_len(64, 1_000)?;
    let stock = AdaptiveSet::from_u64(d, [9, 7, 8, 9, 999])?;
    let odd = Set::rule(d, Rule::Bit(63))?;
    assert!(stock.contains_u64(9)?);
    assert_eq!(stock.count_below(9)?, 2.into());
    assert_eq!(stock.intersection_count(&odd)?, 3.into());

    let wide = Set::rule(Domain::new(1024)?, Rule::EqualHalves)?;
    assert!(wide.contains_bytes(&[0x55; 128])?);
    println!("Matching addresses: {}", wide.cardinality());
    Ok(())
}
```

## Choosing an import

Start with `AdaptiveSet::from_u64` or `AdaptiveSet::from_keys` for an
inventory. Both accept duplicates. For borrowed integers pass
`values.iter().copied()`. Use `Set::from_u64` with a slice for edits
and general algebra. The [ergonomics example](crates/sultanset/examples/ergonomics.rs)
demonstrates the move from defaults to recoverable import.

Both types support `count_below(end)`, `members_from(start)`,
`rank_bytes(key)` and `intersection_count(&other)`. Counts below a
boundary exclude that boundary. `select` is zero based and returns
fixed-width big-endian bytes. `intersection_count` accepts either type.
For a smart pointer such as a lock guard or Cow, pass `&*guard` to
expose the underlying set to the new generic method.

## Importing wide inventories

The [adaptive example](crates/sultanset/examples/adaptive.rs) checks a
1,024-bit inventory against a rule, exports a window and repeats the task
with one outlier. Use `adaptive::AdaptiveSet::from_sorted_bytes_explained`
to see the offers. This strict path requires increasing, distinct keys.
The default minimizes logical buffer bytes within this search. Selection
can cost more time than packed import. Keep `Set` for mutable data or
when a packed list already meets your needs. The new layouts are in memory
only. Use `snapshot::save_adaptive_new` to stream a snapshot directly.
Restoring it returns a packed inventory. For editable and symbolic sets,
use `snapshot::save_new`. Both check limits before creating a new file.
Read a regular file with `snapshot::load(path, limits)` in Rust or
`Set.load(path)` in Python. The reader uses up to 64 KiB of input scratch
in addition to the decoded data and any diagram tables. For a Rust reader
carrying multiple frames, pass the exact length of the next frame to
`snapshot::decode_from(&mut reader, len, limits)`.

Use `try_import` to recover the original buffer on refusal. The default
budget now refuses a forced bitmap if its layout exceeds both 64 KiB
and the input length. Use a practical finite `max_bytes` to opt in to
more, counting the input capacity while the new buffers are built.
`Decision` is non-exhaustive. Include a wildcard when matching refusal
reasons. `is_smallest_offer()` compares the feasible offers by logical
bytes. A different mask outside that search can still be smaller.
The bounded exception search can use different masks for the list and
bitmap. It looks for bits that change together, even across two common
prefixes, and counts exceptions on the full input before pricing a mask.
Allow up to 256 KiB of search scratch outside the layout budget.

Use `Search::Regions` in Rust or `search="regions"` on Python sorted
byte imports to compare a seventh layout. Use this option when the useful
coordinates vary across regions of the same inventory. The default
six-layout search now recognizes groups of bits that change together even
when they are hidden below many unrelated bits.

Ordered windows seek in keys or bitmap coordinates. Select locates
exceptions by their positions in the merged order. Bitmap rank and
select can still scan bitmap words. For repeated intersections, reuse
prepared operands and try `intersection_count` with both adaptive and
packed inputs. An adaptive pair can take longer than a mixed pair.
Include preparation and retained memory when choosing between them.
Use `report.offers()` to inspect the proposals as a slice. Match
`Search` and `Decision` with a wildcard for future additions.

For repeated full-u32 intersection counts, build `Prepared32` indexes
once and reuse them. The optional `sultanset/simd` feature checks for
SSE4.2, POPCNT and AVX2 at runtime on x86-64. It dispatches prepared overlaps, dense
adaptive counts and bitmap rank to guarded CPU-specific functions. Default builds retain the ban on
unsafe code. Other architectures use the portable kernels.

## What ships

- [In memory](crates/sultanset/README.md) supports packed keys,
  decision diagrams, rule exceptions, edits, set algebra, rank, select,
  bounded export and ordered iteration. Optional snapshots carry a checksum.
- [On disk](crates/sultanset-store/README.md) supports local single-writer
  SQLite stores, explicit sync, batch edits, comparisons and checked
  differences. Stream SDC2 or SDC5 directly or publish to a new file.
  Selection minimizes encoded size when both versions are acceptable.

## Moving from another set

- For a `BTreeSet<u64>`, pass `keys.iter().copied()` to
  `AdaptiveSet::from_u64(Domain::new(64)?, ...)`. Keep the original
  until you know the import succeeded and meets your memory budget.
- Add `"roaring"` to the core features for portable Roaring interchange.
  Use `sultanset::roaring::decode32(data, max_members, max_bytes)` and
  `encode32(&ids, max_members, max_bytes)` or the unsigned 64-bit variants
  `decode64` and `encode64`. Only full domains round-trip. Budget for
  expanded keys as well as file bytes. Snapshots use a different encoding.
  A sorted, distinct `Vec<u32>` works directly with `Prepared32::from_sorted(&ids)?`.
- Use `execution::batch_intersection_counts` in Rust or
  `Set.intersection_counts` in Python to count pairs in order. Rust
  offers opt-in reusable 32-bit indexes with a retained-memory limit.
- The Python distribution builds separately. It includes `Set`, `MutableSet`,
  `FixedSet`, `Builder`, `RoaringView`, coverage, batch queries,
  `Set.open` and snapshot I/O.
  Disk-backed edits and prepared indexes require Rust.

## Compatibility and limits

Version 0.2.0 keeps the experimental snapshot v2 from 0.1.1. Readers
reject v1. Combined diagrams retain their logical bit order across
a round trip. Algebra prefers a shared order and can try bounded conversions
for differing orders. A conversion can return `Error::Capacity`.

Use ordinary filenames for databases and change files. Trailing separators
and names ending in `-wal`, `-shm` or `-journal` in any case are rejected.
SQLite owns those names. Keep each store and its recovery files together
under a single path. Checked opens and scans require strictly increasing
block prefixes as well as valid blocks and a matching aggregate count.

The 0.2 API is for early adopters. Retain original data and pin versions
when exchanging files. Snapshot, database and change formats are
experimental. This release makes no cross-version compatibility guarantee.
A checksum does not authenticate the sender. A change file does not
identify its base. No live patch application is provided.

A compact rule can be expensive to enumerate or combine. List diagrams
and symbolic combinations cap their results at one million nodes.
Symbolic combinations also reject more than one million distinct
unresolved pairs with `Error::Capacity`. These are structural limits,
and memory use depends on the workload. Limit exports
and snapshot inputs explicitly. Store counts are limited to 64 bits.
Keep database sidecars together on a trusted local filesystem and call
`sync` before closing. Creation needs a private temporary directory next
to the destination. If the final open fails after publication, a complete
database may already exist. Inspect it before retrying. Discard output from any failed stream. Use local
publication when partial delivery is unacceptable.

Licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE).
See the [project](https://github.com/xtheorem/sultanset) for research
records and more examples.
