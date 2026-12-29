# When does SultanSet change its representation?

A set has a declared **domain**, a collection of **members** and a way of
**storing** them. Adding an ID changes membership. Widening changes the
domain. Reoptimization preserves both the domain and every answer. These
operations can have very different costs.

## Pick a maintenance point

**Adapt at construction. Schedule maintenance during use.** On a service
with a latency budget, build the set and any optional indexes before
accepting requests. Keep edits in manual mode. At a batch boundary or
during a quiet period, decide whether the next phase warrants a conversion
or whether you only want to release unused capacity.

| Event | Work done automatically | What you control |
|---|---|---|
| Ordinary Python `Set` or Rust `AdaptiveSet` import | Sort and deduplicate unordered input. Compare up to six layouts by default. | Force a layout, limit the search or include regional search. |
| Read, rank, count or explain an immutable set | No persistent layout change. | Request `optimize` for space or membership. |
| Edit a `MutableSet` | Update one region per key and maintain its counters. Empty regions disappear. | By default call `optimize` at a convenient boundary. Experimental auto mode considers touched regions during edits. |
| Edit a `FixedSet` | Search sorted keys and move the affected suffix in place. | Set capacity upfront. Refuse new keys when full, remove a key or clear to reuse slots. |
| Edit an `IndexedFixedSet` | Search through a sorted index and move slot numbers. | Same fixed limit. Pay four bytes per slot to avoid shifting wide keys. |
| Edit a `RegionalFixedSet` | Keep slot numbers in sorted blocks. Splits and merges can also move directory entries. | Reserve the whole workspace up front. A cluster can use all available slots. |
| Assign a batch to Rust `Set` | Sort on the calling thread. Keep the base and polarity, updating packed keys or exceptions. | Allow parallel input sorting with `assign_batch_with_max_workers`. |
| Count a batch of intersections | Run serially without building a prepared index by default. | Opt into scheduling with Rust `Workers` or Python `max_workers` above one. Rust index preparation is a separate choice. |
| Finish a Python `Builder`, freeze a mutable set or perform finite algebra on two adaptive inputs | Produce a packed result. | Keep it for edits or algebra, or tune for the next read phase. |
| Save a finite snapshot | Choose a wire encoding from the ordered keys. The in-memory layout stays put. | Choose when to save. No need to optimize first. |
| Python `Set.open` or Rust `InventoryIndex::open` | Validate the entire finite frame and build optional checkpoints where useful. | Bound the index or disable it. The encoded file stays in RAM. |
| Python `Set.load` or Rust `snapshot::load` | Restore a plain inventory as packed keys, or reconstruct the stored symbolic form. | Request a fresh optimization only if useful. A snapshot carries no mutable auto policy. |
| Widen an explicit set to a different domain | Zero-extend the keys and run ordinary selection in the new domain. | Choose the target width, length and budget. Identical adaptive domains can share storage. |
| Import portable Roaring data | Decoding constructs an adaptive inventory. A view keeps the portable representation. | Choose decoding or direct queries. |
| Read or edit the separate Rust disk store | Changing blocks, even for a lookup, can write a dirty block inside a transaction. The format prescribes offsets or bitmaps. | Choose when to commit with sync. Reads can incur I/O before commit. |

This policy controls **when maintenance runs**. Normal inserts can grow
buffers and allocate directory nodes. Edits can shift elements. Batches
can allocate scratch space and replace result buffers. Queries and SIMD
kernels can take different paths for different inputs. File operations,
the allocator, Python and the OS also affect latency. For serial wide
imports see [inventory controls](inventory.md).

For a packed Rust `Set`, a local merge may shift a suffix in the existing
buffer. A scattered batch spanning more than half the old list can replace
the whole buffer. For a symbolic `Set`, batch assignment now preserves
the base and edits exceptions. To construct a separate algebra result,
use `union` or `difference` explicitly. These operations can normalize
a list diagram into packed keys.

## Reserve a fixed number of slots

Suppose each worker can have at most 64 outstanding 1,024-bit IDs.
Reserve 8,192 bytes of key storage per worker. The domain can hold
2¹⁰²⁴ different values, but the working set holds at most 64 at once.

```rust
use sultanset::{Domain, Error, FixedSet};

fn main() -> Result<(), Error> {
    let mut arena = [0u8; 16_384];
    let (left, right) = arena.split_at_mut(8192);
    let d = Domain::new(1024)?;
    let mut a = FixedSet::from_buffer(d, left)?;
    let mut b = FixedSet::from_buffer(d, right)?;
    a.insert(&[42; 128])?;
    assert!(!b.contains_bytes(&[42; 128])?);
    b.insert(&[7; 128])?;
    a.clear();
    assert_eq!(b.len(), 1);
    Ok(())
}
```

In Rust, use a whole number of slots. Each slot holds `ceil(width / 8)`
bytes. A borrowed buffer starts logically empty regardless of its previous
contents. An owned `FixedSet::new(d, 64)?` requests the same key space from
the heap during construction. Both keep the domain and counters separately.
Point reads, edits, capacity refusals and clear run on the calling thread
without allocating. A Rust insertion at capacity returns `Ok(false)` for a
duplicate and `Err(Error::Capacity)` for an absent valid key. Invalid keys
are rejected before capacity is considered. To use immutable operations,
copy live keys explicitly with `Set::from_sorted_bytes(d, a.as_bytes().to_vec())?`.

```python
from sultanset import FixedSet

active = FixedSet([7, 7], width=1024, capacity=2)
active.add(2**1000)
active.add(7)               # duplicate at capacity
try:
    active.add(9)
except OverflowError:
    active.discard(7)       # the application chooses which slot to release
    active.add(9)
assert list(active.freeze()) == [9, 2**1000]
```

The Python binding owns its Rust buffer. Python argument handling and
exceptions can allocate. Freezing copies the live keys. Clearing only
resets the count, so old bytes can survive both deletion and reuse.
Owned construction currently initializes the whole buffer with zeros.
Borrowing leaves existing bytes untouched. If first-touch latency matters,
prepare the caller's pages before entering the critical section. Neither
option pins pages in RAM.

Capacity bounds memory and movement. With capacity C and slot size S, a
successful point edit shifts at most `(C - 1) × S` bytes when C is positive.
In this example that is 8,064 bytes. Ascending inserts shift zero bytes.
Large randomly edited sets can spend more time copying keys than they
save by avoiding allocations. There is no wall-clock deadline guarantee.

## Move slot numbers on wide edits

For a bounded set of wide keys with frequent out-of-order edits, try
`IndexedFixedSet::new(d, 64)?` in Rust or the following in Python.

```python
from sultanset import FixedSet

active = FixedSet([2**1000, 7], width=1024, capacity=64, layout="indexed")
assert active.layout == "indexed"
assert active.to_sorted_bytes(limit=2) == (7).to_bytes(128, "big") + (2**1000).to_bytes(128, "big")
```

The same 64 slots take 8,192 key bytes plus 256 index bytes. The largest
suffix shift drops from 8,064 to 252 bytes. Inserting also writes one key
and its slot number. Lookups follow the index and ordered reads may jump
between distant keys. Keep packed storage for a contiguous view, narrow
keys or mostly ascending inserts. Neither layout changes on its own.

Rust can borrow both slices with
`IndexedFixedSet::from_buffers(d, &mut keys, &mut order)?`.
Supply exactly S bytes per `u32` entry, at most `u32::MAX`
entries. Construction initializes every entry and leaves borrowed key bytes
untouched. Point operations, `clear()`, ordered iteration via `keys()` and
`write_sorted(&mut out)` need no heap allocation after construction.
Clearing reuses storage without erasing it.

All three fixed layouts and `MutableSet` export the same strictly increasing
big-endian keys without domain metadata. Rust's `write_sorted` returns the
byte count, leaves excess space untouched and rejects a short destination
before writing. Python's `to_sorted_bytes(limit=n)` allocates the result
and checks the limit in **members**. Use a snapshot format when the domain
must travel with the data.

## Group slot numbers into blocks

When edits near the front of a large sorted index move too many slot
numbers, try a regional index. Existing keys stay in their original slots.
Ordinary edits shift entries in one block. The index can split, merge or
redistribute entries synchronously as you edit. These operations use
space you reserved at construction. There is no per-prefix quota.

```python
from sultanset import FixedSet

options = dict(width=1024, capacity=4096, layout="regional")
if FixedSet.required_bytes(**options) <= 1024 * 1024:
    live = FixedSet([7, 2**1000], **options)
    live.discard(7)
    assert live.layout == "regional"
    assert list(live.freeze()) == [2**1000]
```

`required_bytes` works for all fixed layouts. Its result includes the
reserved key slots and workspace. The domain length restricts which keys
are valid and has no effect on those buffer sizes. Allow extra space for
object headers, allocator overhead, Python conversions and output.
At 4,096 slots and 1,024 bits per key, the packed buffers take 524,288
bytes. Flat indexing adds 16,384 bytes. Regional indexing adds 25,900.
The regional workspace grows in steps as the maximum block count rises.

In Rust the two buffers can come from independent arenas. Borrowing
starts an empty inventory. Reusing these buffers does not restore old
keys. Allocate and touch pages before the latency-sensitive part of the
program if first-use costs matter. Supply an exact number of whole key
slots and exactly the reported workspace length in four-byte words.
Removal can overwrite the first four bytes of a released slot to link
free storage. Neither removal nor clear securely erases keys.

```rust
use sultanset::{Domain, Error, RegionalFixedSet};

fn main() -> Result<(), Error> {
    let domain = Domain::new(1024)?;
    let capacity = 4096;
    let mut keys = vec![0; capacity * domain.byte_len()];
    let mut index = vec![0; RegionalFixedSet::workspace_words(capacity)?];
    let mut live = RegionalFixedSet::from_buffers(domain, &mut keys, &mut index)?;
    live.insert(&[0xff; 128])?;
    assert!(live.contains_bytes(&[0xff; 128])?);
    live.clear();
    Ok(())
}
```

For compact clusters, also consider `MutableSet`. It can represent many
keys using one shared prefix and a bitmap. The fixed regional index
stores every key at full width and reserves space even for empty slots.

## Move from 32 to 128 bits

```python
from sultanset import MutableSet, Set

small = Set([7, 2**32 - 1], width=32)
wide = small.widen(128)
assert list(wide) == [7, 2**32 - 1]
assert 2**32 not in wide
live = MutableSet(wide, width=128)
live.add(2**100)
```

This is **domain widening** by unsigned zero-extension. The integer 7
stays 7. There is no replication across prefixes and no renumbering.
You can instead use `small.widen(128, length=2**32)` to change the byte
width while keeping the old universe. Both width and declared length
must be at least the original values. Binary operations still require
equal domains. A future complement is relative to the new length.

For a real widening, allow room for the live source, one target-width
key per member and any selected compressed layout. Ten million 128-bit
keys need 160,000,000 bytes for the widened keys alone. Consider widening
directly after loading, before paying for a separate optimization.
Widening refuses rules and complements. For example, taking all odd
32-bit values into a larger space does not make larger odd integers
members. Rebuilding the same rule at 128 bits would change the answer.

## Edit now, tune later

```python
live.update(range(6000))
changed_regions = live.optimize(max_bytes=8192)
frozen = live.freeze(limit=10000)
compact = frozen.optimize(for_="space", max_bytes=4 << 20)
assert frozen == compact
```

The mutable call changes storage in place. It visits all occupied windows
and compares the logical bytes of the list and bitmap in each. On ties
it keeps the current layout. It returns the count of conversions. The
budget is for replacement buffers in that call. Regions that do not fit
are skipped. Spare capacity in a list can remain even after optimization.

**Compaction** keeps the current layouts. A nonempty sparse region retains
its list capacity on deletion, ready for a refill. To release that space
after a large deletion, call `released = live.compact(max_bytes=8192)`
in Python or `let released = live.compact(8192)?;` in Rust. Both return
the reduction in retained buffer bytes. An allocator can keep those pages
in the process. Enabling automatic layout conversion alone still leaves
list compaction to you.

Both mutable maintenance calls scan regions synchronously. Their limits
cover replacement buffers across the call. A small byte budget can still
require a long scan. In Python, omitting the limit uses the constructor's
`max_conversion_bytes` (unlimited by default). If allocation fails,
earlier successful maintenance can remain. Membership stays unchanged.

The immutable call returns a separate value. Space optimization compares
up to seven layouts including prefix regions and arithmetic progressions.
Membership optimization can spend more bytes on faster probes. Account
for conversion cost before doing either. A packed copy produced by
`freeze` is independent and includes full-width keys. Immutable optimization
charges the input, temporary full-width keys if required and output buffers.
These budgets exclude unrelated sets, object headers and process overhead.

## Try automatic maintenance

There are two independent policies. Select either or both.

* **Reclaim spare space on deletion.** Use Python `auto_compact_bytes=8192`
  or Rust `.with_auto_compaction(8192)`. A sparse list with more than 64
  slots can shrink to twice its length once at most a quarter full. This
  preserves some headroom. Allocation failure leaves the deletion in effect
  with the original buffer. The per-call replacement budget defaults to
  zero and is separate from the conversion budget. A replacement requests
  four bytes per remaining offset. If the budget is too small or allocation
  fails, a subsequent effective deletion can try again. Use explicit
  compaction if such retries are undesirable. Explicit `compact` can
  reclaim the remaining headroom.
* **Switch layouts on edits.** Use the following opt-in experiment. It can
  run even when deletion-time shrinking is disabled.

```python
live = MutableSet(width=128, optimization="auto", max_conversion_bytes=8192)
live.update(range(6000))
print(live.explain())
live.difference_update(range(5000))
print(live.explain())
```

In Rust use `MutableSet::new(domain).with_auto(8192)`. A live set counts
earlier effective edits, so its first edit after opt-in can convert. This is a
runtime opt-in experiment. It makes a synchronous decision during an
effective edit. It does not start a thread or learn from reads.

A full window covers 65,536 addresses. Its bitmap costs 8,192 bytes.
A list needs two bytes per member. Manual maintenance prefers a bitmap
above 4,096 members and a list below that point. The automatic policy
asks for a wider margin. It can promote at 5,120 members or more and
demote at 2,048 or fewer, subject to the conversion budget and enough
membership changes. The delay increases after quick reversals.
Smaller domains can use shorter bitmaps. These experimental thresholds
can change.

Use manual maintenance after loading a batch, at the end of a write
phase or when predictable edit latency matters. Try automatic mode when
local density changes substantially and often. Random wide keys may
each need their own directory entry, making packed storage cheaper.
The mutable engine does not discover mathematical rules or run a global
optimizer on each edit. For algebra and transfer, take a finite copy.
For symbolic sets use the existing rule and exception facilities.

## Run the complete examples

Run [Rust](../../crates/sultanset/examples/evolve.rs) and
[Python](../../bindings/python/evolve_example.py) from the repository
root after [building the Python extension](../../bindings/python/README.md#build-from-the-full-repository).

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --features snapshots --example evolve
python bindings/python/evolve_example.py
```

Both examples freeze a 32-bit inventory, check its snapshot, widen to
128 bits and add an ID above the previous domain. For more on persisted
changes see [the store guide](store.md).
