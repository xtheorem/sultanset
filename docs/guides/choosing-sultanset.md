# When to choose SultanSet

Start with the question you need to answer. A list of IDs, a bitmap and
a rule can describe the same set at very different costs.

| Your workload | Where to start |
|---|---|
| A compact, read-only inventory of wide or structured IDs | [Rust `AdaptiveSet`](../../crates/sultanset/README.md#adaptive-import) or [Python `Set`](../../bindings/python/README.md) |
| Find the allowed values missing from an inventory | [Rust `Set`](rust.md#try-the-in-memory-library) or Python set operators with a supported rule |
| Edit wide keys and commit batches to local disk | [Rust store](store.md) |
| Edit and probe clustered wide IDs in memory | [MutableSet and local maintenance](evolution.md) |
| Exchange portable unsigned 32- or 64-bit Roaring files | [SultanSet interchange](#moving-existing-data) for bounded inventories, [CRoaring](https://github.com/RoaringBitmap/CRoaring) to keep compressed mutable bitmaps |
| Repeatedly count overlaps of full-domain u32 inventories | Compare [Rust `Prepared32`](../../crates/sultanset/README.md#repeated-32-bit-counts) with CRoaring on your inputs |
| Ordinary Python membership and frequent changes | Python's mutable `set` |
| A dense, small universe or a few long ranges | A plain bitmap or an interval set, respectively |
| Build arbitrary Boolean formulas | A general-purpose decision diagram library |

## Where the 1,536 bytes go

Run this example with the [Python binding](../../bindings/python/README.md#build-from-the-full-repository).
The input is deliberately structured. A device test varies twelve flags
in a 1,024-bit word, then tries a thirteenth bit in a single extra test.

```python
from sultanset import Set

def vector(i):
    return sum(((i >> bit) & 1) << (80 * bit) for bit in range(12))

keys = [vector(i) for i in range(4096)]
regular = Set(keys, width=1024)
keys.append(1 << 1000)
seen = Set(keys, width=1024)

data = b"".join(key.to_bytes(128, "big") for key in keys)
packed = Set.from_sorted_bytes(data, width=1024, layout="packed")
assert list(seen) == list(packed) == keys
assert seen.to_sorted_bytes(limit=len(keys)) == data
for inventory in (regular, seen, packed):
    print(inventory.layout, inventory.retained_bytes)
```

On the 0.2.0 Windows x64 CPython 3.13 wheel, the three outputs were
`dense 1408`, `dense_exceptions 1536` and `packed 524416`.
All 4,096 combinations of the original flags fit in one 4,096-bit map.
The extra test gets a separate entry. That saves doubling the bitmap
to include one more varying bit.

| Retained buffer in the automatic layout | Bytes |
|---|---:|
| Fixed part of the 1,024-bit key | 128 |
| Twelve records describing which bits to gather from each 64-bit word | 768 |
| Bitmap of flag combinations | 512 |
| One full-width exception | 128 |
| **Total** | **1,536** |

The packed alternative holds 4,097 × 128 bytes. Both figures count
Rust buffer capacities after import. Python objects, Rust headers,
allocator overhead, temporary full-width keys and later query results
are outside these totals. Neither figure predicts file size.

### Ask for the count or ask for the set

Continue with the same `seen`. Suppose an input passes when its binary
representation has an odd number of ones. Flipping the low bit pairs
each passing input with a failing one, so exactly half the universe passes.

```python
valid = Set.odd_parity(width=1024)
passed = seen.intersection_count(valid)
assert passed == sum(key.bit_count() % 2 for key in keys) == 2049
assert seen.cardinality() - passed == 2048
untested = valid.cardinality() - passed
assert untested == 2**1023 - 2049
```

This direct count reads the compact inventory without building an
intersection or enumerating the rule. If you need actual examples of
untested inputs, keep the difference as a set.

```python
missing = valid - seen
assert missing.cardinality() == untested
assert missing.first(5) == [2, 4, 7, 8, 11]
```

The difference still represents the rule symbolically. Combining a rule
with an adaptive input temporarily unpacks that input to full-width keys, so the
1,536-byte figure no longer describes this operation. Use `first(n)`
to bound output and `cardinality()` when the count exceeds Python's
`len` limit.

Python exposes odd parity, complement and set algebra. Rust also offers
empty, full, single-bit and equal-halves rules. These built-ins do not
accept arbitrary callbacks. Some combinations can exceed the
[decision diagram limits](rust.md#try-the-in-memory-library).

## Choosing a layout

SultanSet compares up to six layouts for the whole inventory at import.
In Python, inspect `layout` and `retained_bytes`. In Rust, use
`AdaptiveSet::try_import` and inspect `report.offers()` for prices and
reasons. The [selection contract](../evidence.md#selection)
explains how the search proposes masks and handles a tight budget.

| Python layout | What it stores | Bytes for the same 4,097 keys |
|---|---|---:|
| `packed` | Every key at full width | 524,416 |
| `projected` | One shared template and the span from lowest to highest varying bit | 516,350 |
| `masked_list` | Just the varying bits of each key in a sorted list, plus the mask description | 9,154 |
| `dense` | A bitmap indexed by the varying bits | 1,984 |
| `masked_exceptions` | A masked list with outliers stored separately | 9,216 |
| `dense_exceptions` | A bitmap with outliers stored separately | 1,536 |

To reproduce any row, change `layout="packed"` in the first example
and add `max_bytes=1 << 20` in the same call. This cap covers the
simultaneous Rust input and layout buffers. Use a realistic cap when
forcing a bitmap. Each extra varying bit doubles its bit count.

The selector minimizes logical buffer bytes among feasible offers.
It cannot guarantee a globally optimal encoding or the fastest queries.
For unstructured data, compare packed storage first. Searching for a smaller layout adds work even when packed wins.

## Repeated 32-bit counts

These measurements use a separate, read-only Rust index for the full
unsigned 32-bit universe. An ID belongs exactly when it occurs in the
input list. Each cell counts pairs where `Prepared32` took less time than
ordinary CRoaring to count the intersection of two prebuilt indexes.
The tests used a shared Ryzen 9 5900XT on Windows x64, comparing the
median of eleven warm batch averages per pair. Timings exclude building
or converting the indexes.

| Input pairs | Default Rust | Opt-in x86-64 `simd` |
|---|---:|---:|
| [Earlier census trial](../evidence.md#intersection-counts) | 65/80 | 71/80 |
| [Final challenge](../../experiments/qualification/README.md#competitive-replays) | 23/40 | 35/40 |
| Same challenge excluding ten progression controls used during development | 13/30 | 25/30 |
| Irregular sparse subset of that challenge | 0/8 | 5/8 |

The last two rows are subsets. The eight sparse pairs were close with
SIMD, totaling 46.52 µs against CRoaring's 47.06 µs. With the default
build they took 72.78 µs against 38.54 µs. The control timings also
varied. Compare within a run and test run-optimized CRoaring too.

Building a second index costs memory and time. In the earlier census
trial, converting existing adaptive sets needed an estimated 67.95 rounds of equal reuse
with the default build and 61.32 with SIMD. Round up to 68 and 62 full
rounds respectively to beat direct adaptive counts. See the
[calculation](../../experiments/prepared32/README.md).
Keep the original inventory for rank, select and ordered output.
[Replay the measurements](../../experiments/qualification/README.md#competitive-replays)
before choosing an index for your workload.

## When the answer changes

- **Scattered 64-bit IDs.** In the [edit trials](../../experiments/qualification/README.md#competitive-replays)
  two sets started with 16,384 keys each across the full domain. After
  1,024 shuffled additions and 1,024 removals, a repeated count took
  61.75 µs for a packed Rust `Set`, 81.75 µs for a sorted vector and
  2,078.95 µs for CRoaring Bitmap64. The vector won on lookups and
  ordered output. SultanSet used batch edits and the others used point edits.
- **Dense 64-bit IDs.** Starting with odd keys in `[0, 32768)` and the
  same edit counts reversed the result. CRoaring took 0.30 µs for a
  repeat count and the packed batch path took 61.75 µs. Both edit
  comparisons use medians across ten seeds on the same shared host.
- **Python.** In [three CPython 3.13 workloads](../../experiments/qualification/README.md#installed-python-comparison),
  the built-in `set` was faster to build, probe and export in order.
  SultanSet was faster at `intersection_count` than `len(a & b)` on
  built-in sets, which constructs a result to count it.

## Moving existing data

Import portable Roaring bytes with [Rust's optional codec](rust.md#portable-roaring)
or [Python's Set.from_roaring](../../bindings/python/README.md#portable-roaring).
Specify the width and bound both the wire bytes and the number of expanded
members. A short run can represent many keys. For membership and
intersection counts directly on portable data, use Python's `RoaringView`
or the Rust borrowed or owned views. For a sorted slice of distinct `u32` IDs you can
also go directly to `Prepared32::from_sorted`. Preserve width and length
separately for raw sorted bytes. SultanSet snapshots use their own format.

Python `Set` is immutable. Use `MutableSet.freeze()` for a copy that can
participate in algebra. Binary algebra requires matching
width and length. A probe outside the declared universe raises
`ValueError`. See the [Python API](../../bindings/python/README.md)
for bounded iteration, bulk lookup and strict byte import.
