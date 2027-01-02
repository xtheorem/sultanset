# SultanSet

Work with exact sets of 1- to 1,024-bit unsigned addresses in memory.
The default build has no SQLite dependency.

Use Rust 1.88 or newer. Add `sultanset = "0.2.0"` under `[dependencies]`
in your application's `Cargo.toml`. See the
[API documentation](https://docs.rs/sultanset/0.2.0/sultanset/) or
[build from source](https://github.com/xtheorem/sultanset#rust-from-a-checkout).

- `AdaptiveSet` holds a finite inventory that you build once and query.
  It accepts keys in any order and picks a compact layout.
- `Set` holds an editable list or a symbolic rule, with set algebra and
  snapshots.

Both answer membership, ordered ranges, rank, select and exact counts.

Try `cargo run --release --example labs` in the crate source directory.
Two 1,024-bit logs agree on every pair of switches. Count how many tests
in each log turn on three particular switches together, then retrieve
the first missing input without enumerating the 2¹⁰²¹ possibilities.

For a known maximum number of live IDs, `FixedSet` keeps sorted keys in
one buffer. Use `FixedSet::new(domain, capacity)` to allocate it once
or borrow storage directly from a stack frame or arena.

```rust
use sultanset::{Domain, Error, FixedSet};

fn main() -> Result<(), Error> {
    let mut storage = [0_u8; 8192];
    let mut active = FixedSet::from_buffer(Domain::new(1024)?, &mut storage)?;
    assert_eq!(active.capacity(), 64);
    active.insert(&[0xff; 128])?;
    assert!(active.contains_bytes(&[0xff; 128])?);
    active.clear();
    Ok(())
}
```

Point operations use no heap allocations and run on the calling thread.
An absent key at capacity returns `Error::Capacity` on insertion. Deletion
frees a slot. Clearing keeps the storage and does not wipe bytes. Searches
take logarithmically many comparisons. An edit can move an entire suffix.
Use `as_bytes()` for the live keys in increasing big-endian order.

For frequent middle edits on wide keys, try `IndexedFixedSet::new(domain, capacity)`.
It reserves four extra bytes per slot to move slot numbers instead of whole
keys. You can also supply both buffers yourself.

```rust
use sultanset::{Domain, Error, IndexedFixedSet};

fn main() -> Result<(), Error> {
    let mut keys = [0u8; 64 * 128];
    let mut order = [0u32; 64];
    let mut ids = IndexedFixedSet::from_buffers(Domain::new(1024)?, &mut keys, &mut order)?;
    ids.insert(&[0xff; 128])?;
    ids.insert(&[0; 128])?;
    assert_eq!(ids.keys().next(), Some(&[0; 128][..]));
    let mut out = [0; 256];
    assert_eq!(ids.write_sorted(&mut out)?, 256);
    Ok(())
}
```

Indexing adds indirection to probes and ordered reads. For larger
inventories, `RegionalFixedSet` divides the ordered index into blocks.
Most edits move slot numbers within one block. Structural edits may also
move entries in the directory. The capacity is shared by all blocks.
Use `RegionalFixedSet::new(domain, capacity)?` for owned storage or
provide two slices from your arena.

```rust
use sultanset::{Domain, Error, RegionalFixedSet};

fn main() -> Result<(), Error> {
    let d = Domain::new(128)?;
    let capacity = 4096;
    let mut keys = vec![0u8; capacity * d.byte_len()];
    let mut workspace = vec![0u32; RegionalFixedSet::workspace_words(capacity)?];
    let mut live = RegionalFixedSet::from_buffers(d, &mut keys, &mut workspace)?;
    live.insert(&17u128.to_be_bytes())?;
    assert!(live.contains_bytes(&17u128.to_be_bytes())?);
    Ok(())
}
```

All three fixed layouts
and `MutableSet` support `write_sorted` into a caller's byte slice.
This writes just the keys in increasing big-endian order. Keep the domain
separately. A short slice returns `Error::OutputLimit` before any write.

For ongoing edits and point probes on clustered keys, use
`MutableSet`. It keeps a separate list or bitmap in each occupied
window of 65,536 addresses. Its maintenance is local and manual by
default. Nonempty lists keep their capacity after deletions. Schedule
`compact(max_bytes)` to reclaim slack and `optimize(max_bytes)` to switch
layouts. Only `with_auto` enables experimental switching on edits.
Separately, `with_auto_compaction(max_bytes)` lets deletion shrink a
sparse list when at most a quarter full and above 64 slots. Each call
charges a separate budget for these replacement buffers.

```rust
use sultanset::{Domain, Error, MutableSet};

fn main() -> Result<(), Error> {
    let mut ids = MutableSet::new(Domain::new(32)?);
    for id in 0..6000u32 {
        ids.insert(&id.to_be_bytes())?;
    }
    ids.optimize(8192)?; // in place, budget for replacement buffers
    let copy = ids.to_packed(6000)?;
    let wide = copy.widen(Domain::new(128)?, 1 << 20)?;
    assert!(wide.contains_u64(42)?);
    assert!(!wide.contains_u64(1 << 32)?);
    Ok(())
}
```

Each mutable region has a directory entry. Random wide keys with little
locality may cost much more than a packed list. Use `to_packed(limit)`
for an independent finite copy supporting richer queries.
`Set::widen` accepts plain packed keys. `AdaptiveSet::widen` also accepts
compressed inventories. Neither narrows the declared domain or expands
a rule. An actual widening budgets the live source, full target-width
keys and selected layout together. A finite snapshot loads as packed
keys. Use `into_adaptive` to transfer those buffers into a fresh selection,
or call `optimize` to keep the original and tune a separate copy.

Enable the optional `roaring` feature for portable interchange. Use
`roaring::decode32(data, max_members, max_bytes)` or `decode64` to build
an `AdaptiveSet`. Use `encode32` or `encode64` to write one. Only full
unsigned domains round-trip. Budget for the expanded keys as well as
the file. Native snapshots retain different information.

```rust
use sultanset::{AdaptiveSet, Domain, Error, Rule, Set};

fn main() -> Result<(), Error> {
    let small = Domain::with_len(64, 10)?;
    let inventory = AdaptiveSet::from_u64(small, [7, 2, 7])?;
    assert!(inventory.contains_u64(7)?);
    assert_eq!(inventory.count_below(7)?, 1.into());
    let odd = Set::rule(small, Rule::Bit(63))?;
    assert_eq!(inventory.intersection_count(&odd)?, 1.into());

    let domain = Domain::with_len(64, 1_000)?;
    let stock = Set::from_u64(domain, &[9, 7, 8, 9, 999])?;
    let odd = Set::rule(domain, Rule::Bit(63))?;
    assert_eq!(stock.difference(&odd)?.to_u64_vec(10)?, [8]);
    assert_eq!(stock.rank(10)?, 3.into());

    let wide = Domain::new(1024)?;
    let equal = Set::rule(wide, Rule::EqualHalves)?;
    assert!(equal.contains_bytes(&[0x55; 128])?);
    assert_eq!(equal.cardinality().try_u64(), Err(Error::CountOverflow));
    Ok(())
}
```

A domain of length L admits keys in `[0,L)`. Width fixes the key length
in bytes, rounded up. Use big-endian bytes with unused high bits zero.
Bit zero is the most significant live bit. Binary operations require
identical domains. Use `Count` for large results and endpoints. An entire
1,024-bit universe needs 1,025 bits to count.

`count_below(end)` counts members strictly below `end`, so a member equal
to `end` is excluded. The domain length is a valid endpoint but not a valid
key. `contains_u64` returns an error for a value outside the domain rather
than `false`. `rank_bytes(&key)` is `count_below` for a wide key.
`intersection_count` accepts a `Set` or an `AdaptiveSet` on either side.

## Inspect and tune an inventory

```rust
use sultanset::{AdaptiveSet, Domain, Error, adaptive::Goal};

fn main() -> Result<(), Error> {
    let stock = AdaptiveSet::from_u64(Domain::new(1024)?, (0..4096).map(|i| 3 * i))?;
    let small = stock.optimize(Goal::Space, 4 << 20)?;
    let lookup = small.optimize(Goal::Membership, 4 << 20)?;
    println!("{:?}", small.explain());
    assert_eq!(lookup.range_count(30..60)?, 10.into());
    Ok(())
}
```

`explain()` reports the current layout, retained buffer capacity and
logical bytes for a full-width list. `info.layout.description()` describes
the lookup strategy. Keep the report from `try_import` for original offers.
Use `Options::default().with_search(Search::Regions)` followed by
`import_u64`, `import_keys` or `import_bytes` to widen selection at import.
Use `AdaptiveSet::from_bytes` for unordered raw keys with default options.

`Goal::Space` considers regional storage and keeps the current layout
on ties. `Goal::Membership` can increase storage for repeated point lookups.
Benchmark conversion and your actual probes. The byte ceiling includes
the live input, conversion keys and result buffers. A tight budget can
leave storage unchanged. A plain editable list can transfer its allocation
with `into_adaptive(options)` or pay for a copy with `optimize`.

With `snapshots`, use `snapshot::InventoryIndex::open(path, limits)`
on a plain finite frame or `InventoryIndex::new(bytes, limits)` to borrow
or own it. `IndexLimits` defaults to 64 MiB for encoded data plus 1 MiB
for checkpoints. Queries include membership, rank, range counts and
selection. Use `snapshot::load` for rules and complements.

## Count a batch of intersections

```rust
use sultanset::{AdaptiveSet, Domain, execution::batch_intersection_counts};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let d = Domain::new(1024)?;
    let a = AdaptiveSet::from_u64(d, [1, 2, 3])?;
    let b = AdaptiveSet::from_u64(d, [2, 3, 4])?;
    let out = batch_intersection_counts(&[a, b], &[(0, 1), (1, 1)], Default::default())?;
    assert_eq!(out.counts, [2.into(), 3.into()]);
    Ok(())
}
```

Pair indices start at zero. Both inventories in each pair must have
the same domain. All batches run serially by default. Opt into worker
scheduling with `BatchOptions::new().with_workers(Workers::AutoMax(4))`.
For edits, `Set::assign_batch` sorts on the calling thread. Use
`assign_batch_with_max_workers` to allow parallel input sorting. Check
`out.report` for actual worker and index use. For repeated batches,
`execution::BatchExecutor` can retain optional 32-bit indexes across
calls. Its preparation budget covers retained index bytes. Account
separately for the inputs, outputs, construction and thread stacks.

## Repeated 32-bit counts

For a full unsigned 32-bit universe, `Prepared32` offers a separate
read-only index with membership and allocation-free intersection counts.
Build directly from integer slices when those are your only queries.
At least three distinct, evenly spaced values need no heap payload
once built. The index checks the actual gaps, so missing or extra
values never get silently filled in.

```rust
use sultanset::{Error, Prepared32};

fn main() -> Result<(), Error> {
    let left = Prepared32::new(&[9, 1, 9, 65_536])?;
    let right = Prepared32::from_sorted(&[1, 8, 65_536])?;
    assert_eq!(left.intersection_count(&right), 2);
    assert!(left.contains(9));
    Ok(())
}
```

`from_sorted` requires strictly increasing integers. If you already own
an `AdaptiveSet`, `inventory.prepare32()?` builds an independent copy.
It refuses clipped domains and widths other than 32. Preparation takes
time and may increase memory. Compare `retained_bytes()` and the cost
of your actual query mix before converting. Keep the original set for
rank, select, iteration or intersections with other representations.

For repeated counts, try `features = ["simd"]` on the `sultanset`
dependency. No code changes or native compiler flags are needed.
On x86-64 this enables runtime checks for SSE4.2 on comparable sparse
lists, AVX2 for uneven pairs and POPCNT with optional AVX2 on larger bitmap overlaps. Other
targets keep the portable implementation. The default build forbids
unsafe code. The x86-64 feature also accelerates dense adaptive
counts and rank with checked CPU dispatch. Index contents are unchanged.

## Adaptive import

| Input | Call | Sorting |
|---|---|---|
| Integers in any order | `AdaptiveSet::from_u64(domain, values)` | Sorts, drops duplicates |
| Fixed-width keys in any order | `AdaptiveSet::from_keys(domain, keys)` | Sorts, drops duplicates |
| Strictly increasing key buffer | `AdaptiveSet::from_sorted(domain, bytes)` | None, refuses disorder |

Those calls choose the layout automatically. To cap memory, force a layout
or read the comparison, sort first and pass `Options` to `try_import`:

```rust
use sultanset::{AdaptiveSet, Domain, adaptive::{Layout, Options}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let domain = Domain::new(64)?;
    let sorted = domain.sorted_u64((0..1000).rev())?;
    let options = Options::default()
        .with_max_bytes(20_000)
        .with_layout(Layout::MaskedList);
    let (set, report) = AdaptiveSet::try_import(domain, sorted, options)?;
    assert_eq!(set.layout(), Layout::MaskedList);
    assert!(report.peak_bytes <= 20_000);
    Ok(())
}
```

Sorting is a separate step because `max_bytes` does not cover it.
`Domain::sorted_u64` holds every input integer and then the output.
`Domain::sorted_keys` collects keys into a single buffer. Unsorted keys
with strides of 1 through 9, 16, 32, 64 or 128 bytes sort in place. Other
strides also use a slice reference per key and a second output buffer.
Use `Domain::sort_bytes` to reuse an owned buffer. Large unsorted
128-byte keys may use up to 16 workers including the caller. Pass
`std::num::NonZeroUsize::MIN` to `sort_bytes_with_max_workers` or
`KeyBuffer::finish_with_max_workers` for serial sorting. Duplicates count
until they are dropped. A refused `try_import` returns the sorted buffer, so
you can retry without sorting again. The [ergonomics example](examples/ergonomics.rs)
shows this for 1,024-bit keys.

`from_sorted_bytes` takes a sorted buffer and `Options` without a report.
The [inventory example](examples/adaptive.rs) uses the explained version.
Both consume the vector, including on error.

Ties keep the first offer in the report, starting with packed. It can store just a changing
span, gather scattered bits into a shorter list or use them as a bitmap
index. A bounded search can choose different masks for lists and bitmaps,
keeping exceptions as separate sorted keys. It can also find groups of
bits that change together. Every member is checked. The selector compares logical buffer
lengths, including templates, gather instructions and exceptions.
`Selection::is_smallest_offer()` reports whether the choice is proven to
be the smallest of these offers within your budget. It covers no other
mask or encoding. In one test with 10,000 keys split 60:40 between two
prefixes, the search found a 40,264-byte bitmap with exceptions. The
earlier search chose a 50,072-byte list and also reported a zero gap.
False means unproven. `gap_bytes()` states the same claim as `Some(0)`
or `None` and is never positive. Neither says anything about speed.

For a sorted inventory with distinct clusters, runs or strides, set
`Options { search: Search::Regions, ..Default::default() }`. This adds a
seventh offer. It splits the keys by leading bits up to six times along
each path, then keeps a split only when the two children together cost
less. Each region stores a first key and either the remaining suffixes,
an arithmetic progression, or a bitmap of occupied steps. The directory
is included in the price. Numeric steps require a constant prefix above
the last eight bytes. A local bitmap spans at most 65,536 steps.
The search minimizes buffer bytes within this family. A smaller layout
can take longer to query. The default still compares six offers.

Set `max_bytes` to cap input capacity plus simultaneous new layout buffers.
This excludes search scratch (up to 256 KiB for exception discovery),
headers, shared ownership, counts and allocator overhead. Use `Search::Span` for a shorter search.

Always cap a forced bitmap. Its space doubles with each varying bit.
Without a cap, forcing `Dense` or `DenseExceptions` is refused with
`Decision::LimitRequired` if the layout exceeds both the input length and
64 KiB. To accept a larger one, set `max_bytes` to at least the input
capacity plus the layout size, which an automatic import reports exactly.
Automatic import never builds a bitmap larger than its input.

A failed automatic allocation keeps packed input. A forced unavailable
layout or oversized input returns `Error::Capacity`. Use
`AdaptiveSet::try_import` for the same diagnostics on success and to
recover the original allocation and refusal reason on error.

Check `bytes.capacity()` before import. Incremental growth can reserve
much more than the logical length. Consider `shrink_to_fit()` first
and check the resulting capacity. That preparation has its own cost.
Even a one-byte shortfall can exclude all smaller layouts. Packed storage
can then be the smallest **feasible** offer while a smaller one was priced.
Inspect `PeakLimit` entries and `retained_bytes` before accepting it.

Use `contains_bytes`, `cardinality`, `iter`, `members`, `rank` and `select`.
Windows seek in sorted keys or bitmap coordinates. Projected rank uses
binary search and select restores only the requested key. Bitmap rank
counts set bits in preceding words. Windows skip those words. Select
locates exceptions by binary search on their merged positions. Each
comparison can require a bitmap rank.
`intersection_count` accepts another adaptive import or an ordinary set,
including an edited rule. `overlap` is the older name for the first case.
Two adaptive imports also support `union`, `intersection`, `difference`
and `symmetric_difference`. These preserve the inputs and return a new
editable `Set` with full-width result keys. Their domains must match.
When both layouts are regional, counts compare overlapping leaves directly.

Use `to_sorted_bytes(limit)` to recover the original buffer contents and
`to_packed(limit)` for an independent editable copy. With the
`snapshots` feature, use `snapshot::save_adaptive_new(&stock, path, limits)`
to stream directly to a new file or `snapshot::save_new` for a `Set`.
Both check limits before file creation and sync file contents. A failed
write can leave a partial file. Sync the parent directory separately
where required. Read a regular file with `snapshot::load(path, limits)`
or one frame with `snapshot::decode_from(&mut reader, len, limits)`.
The reader uses up to 64 KiB of input scratch in addition to the restored
keys and any diagram tables. Pass the exact frame length in bytes.
The limit counts members. Keep the original and the output in your memory
budget. The adaptive layout itself has no persistent encoding.

## Ordinary sets

Use `members` or `runs` for a bounded window. A concise rule can still
take an impractical time to enumerate. Packed edits can move the rest
of a vector. Diagram cost depends on variable order, and unsupported
orders or excessive diagrams can return errors. Imports into list
diagrams and symbolic combinations limit the result to one million
nodes. Combinations also limit distinct unresolved pairs to one million.
A small result can still exceed this work limit. Natural-order diagrams
support direct numeric traversal. Other orders can require a full graph
scan for each tested prefix.

Combinations of ordinary rules use natural order, from the most to the
least significant bit. This suits comparisons of nearby fields.
`Rule::EqualHalves` stays compact by testing corresponding bits of the
two halves together. Other rules adopt that paired order when combined
with it. Large natural results switch to paired order only if it is at
least 16 times smaller or natural order exceeds a limit. Operands in
different orders are converted exactly, with at most one million steps
in each attempt. If no attempted order fits, the operation returns
`Error::Capacity` and leaves both operands unchanged.

For relations that cross, choose an order that keeps related bits
together. Pass the same non-natural `Order::Custom` to `Set::symbolic`
for each primitive. A custom permutation identical to natural order
uses the natural policy.

For combined diagrams in numeric order, rank and select build a table
of subtree counts per call, then follow one path. The table uses at most
16 eight-byte words per node. A primitive rule has its own counting
formula. Other orders can still require many passes. Selecting from an
edited set can also build a prefix sum over the edits. When repeatedly
querying a finite list, consider `to_packed(limit)` once for reuse.
Filtering a list diagram avoids numeric traversal for counts. In
non-natural order, `rejected()` can buffer and sort the rejected keys.

Use `snapshots` for experimental bounded snapshot encoding. Snapshots
record the bit order of rules and combined diagrams. Version 0.2.0 writes
format 2 and refuses format 1 from 0.1.0. Keep original inputs because
file formats may change. For disk-backed explicit sets see
[the companion store](https://github.com/xtheorem/sultanset).

Licensed under MIT OR Apache-2.0.
