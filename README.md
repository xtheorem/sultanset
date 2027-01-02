# SultanSet

[![Rust](https://github.com/xtheorem/sultanset/actions/workflows/rust.yml/badge.svg?branch=main)](https://github.com/xtheorem/sultanset/actions/workflows/rust.yml)
[![Python distributions](https://github.com/xtheorem/sultanset/actions/workflows/python.yml/badge.svg?branch=main)](https://github.com/xtheorem/sultanset/actions/workflows/python.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE)

*How little must we possess to make how much accessible?*

**Compare the IDs you have with a rule too large to list. Get an exact answer.**

SultanSet is a Rust library with Python bindings for exact sets of unsigned
integers **from 1 to 1,024 bits wide**. Keep an IPv6 address, a 256-bit
identifier or a composite key intact. Count matches, find missing keys
and retrieve them in order without mapping them to smaller IDs.

**[Release 0.2.0](https://github.com/xtheorem/sultanset/releases/tag/v0.2.0)** ·
[Install](#start-with-020) ·
[Python guide](bindings/python/README.md) ·
[Choosing SultanSet](docs/guides/choosing-sultanset.md) ·
[Changes](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

### Which lab missed the test?

Two labs each run 4,096 tests on a device with 1,024 switches. Their
reports agree on every switch and **every pair of switches**. A defect
appears when three particular switches are on together. One lab tried
that combination six times. The other missed it entirely.

Keep the exact logs and ask the question after the tests have run.
The same hidden relationship changes which bits are cheapest to index.
Both logs use a bitmap with exceptions, but their masks and sizes differ.
Try the [Rust example](crates/sultanset/examples/labs.rs) or its
[Python twin](bindings/python/labs.py) on these constructed inputs.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example labs
```

[Explore five demonstrations](docs/guides/tour.md) ·
[Check all 524,800 counts](experiments/structure/matched.py) ·
[Compare two Unicode test suites](experiments/acceptance/emoji.md)

## Start from source

In a source checkout, run Cargo from the crate directory or use the
manifest path shown below. Build the Python extension before importing it.
The [five-minute walkthrough](docs/guides/inspect.md) uses the same
1,024-bit inventory in both languages. It shows how to inspect the
selected layout, tune for repeated lookups and query a saved inventory
without expanding its keys.

**Choose a layout at construction. Schedule maintenance yourself.**
By default, reads and edits leave layout decisions to you. See
[when SultanSet reoptimizes](docs/guides/evolution.md) for explicit
compaction and experimental edit-time switching.
When you know the maximum number of live keys,
[`FixedSet`](docs/guides/evolution.md#reserve-a-fixed-number-of-slots)
keeps them in one buffer. Rust can borrow the buffer from your application.
For frequent middle edits on wide keys, [`IndexedFixedSet`](docs/guides/evolution.md#move-slot-numbers-on-wide-edits)
or Python's `FixedSet(..., layout="indexed")` trades four extra bytes per
slot for moving slot numbers on edits. For larger inventories, try
[`RegionalFixedSet`](docs/guides/evolution.md#group-slot-numbers-into-blocks)
or `layout="regional"` to keep most shifts within one block.

Edit a `MutableSet`, request local maintenance, then freeze a version for
algebra or transfer. Use `ids.widen(128)` in Python to bring 32-bit IDs
into a larger domain without assigning new numbers.

## How many test inputs pass?

Suppose a device accepts 1,024-bit inputs with an odd number of one bits.
Your test suite exercises every combination of twelve flags spaced 80 bits
apart, plus one input that sets a completely different bit.

**Rust** · [Run the complete example](crates/sultanset/examples/flags.rs)

```rust
use sultanset::{AdaptiveSet, Domain, Error, Rule, Set};

fn main() -> Result<(), Error> {
    let domain = Domain::new(1024)?;
    let mut samples = Vec::new();
    for flags in 0u16..4096 {
        let mut key = [0u8; 128];
        for bit in 0..12 {
            key[127 - 10 * bit] = ((flags >> bit) & 1) as u8;
        }
        samples.push(key);
    }
    let mut outlier = [0u8; 128];
    outlier[2] = 1; // bit 1000 in a big-endian key
    samples.push(outlier);

    let seen = AdaptiveSet::from_keys(domain, &samples)?;
    let valid = Set::rule(domain, Rule::OddParity)?;
    assert_eq!(seen.intersection_count(&valid)?, 2049.into());
    assert!(seen.iter().eq(samples));
    println!("{:?}, {} bytes", seen.layout(), seen.retained_bytes());
    Ok(())
}
```

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example flags
```

**Python** · [Build the bindings](bindings/python/README.md#build-from-the-full-repository)

```python
from sultanset import Set

def vector(i):
    return sum(((i >> bit) & 1) << (80 * bit) for bit in range(12))

samples = [vector(i) for i in range(4096)] + [1 << 1000]
seen = Set(samples, width=1024)
valid = Set.odd_parity(width=1024)

assert valid.cardinality() == 2**1023
assert seen.intersection_count(valid) == 2049
assert list(seen) == samples
print(seen.layout, seen.retained_bytes)  # dense_exceptions 1536
```

Half of the 4,096 combinations pass, and so does the outlier. SultanSet
counts them directly against the rule. It never enumerates the 2¹⁰²³
valid inputs.

**The outlier added just 128 bytes.** In this constructed example, SultanSet
uses the twelve flags to index a 4,096-bit bitmap and keeps the outlier
separately. Its retained buffers grew from 1,408 to **1,536 bytes**.
Storing all 4,097 keys at full width took **524,416 bytes**, about 341 times
as much. These are Rust buffer capacities on Windows x64. They exclude
Python objects, temporary storage and allocator overhead.
[Reproduce the sizes and find the first five missing inputs](docs/guides/choosing-sultanset.md#where-the-1536-bytes-go).

## What the library learns from your keys

> Timsort exploits existing order. SultanSet exploits existing mathematical structure.

[Python's Timsort](https://github.com/python/cpython/blob/main/Objects/listsort.txt)
looks for ordered runs. SultanSet looks for shared bits, dense regions
and exceptions when you import an inventory. It compares up to six
layouts by logical buffer size. If the keys have little structure, it can
keep them packed. You can [inspect the offers or set a memory budget](crates/sultanset/README.md#adaptive-import).

The smallest layout can take longer to build or query. For a one-off
scan, start with sorted keys. For repeated queries, measure the cost of
building the index alongside the time it saves.

## Choose a starting point

| I want to… | Start with | Main cost |
|---|---|---|
| Search an inventory with unknown structure | [AdaptiveSet](crates/sultanset/README.md#adaptive-import) | Selection scans the input to save buffer space |
| Edit a set or combine it with a mathematical rule | [Set](crates/sultanset/README.md) | Diagram size depends on bit order |
| Repeatedly count common IDs in two 32-bit lists | [Prepared32](crates/sultanset/README.md#repeated-32-bit-counts) | A separate index can use more memory |
| Count overlaps across many pairs | [Batch queries in Rust and Python](docs/guides/inventory.md#count-many-intersections) | Workers pay off only when the batch has enough work |
| Keep edits on local disk | [Store](crates/sultanset-store/README.md) | Explicit sync and one writer |
| Query while editing clustered IDs in RAM | [MutableSet in Rust and Python](docs/guides/evolution.md) | Local maintenance is manual by default. Automatic switching is experimental |
| Keep a bounded working set in preallocated storage | [Packed, indexed or regional fixed storage](docs/guides/evolution.md#reserve-a-fixed-number-of-slots) | Middle edits shift keys or slot numbers. A new key at capacity is refused |
| Work directly with Python integers | [Python Set](bindings/python/README.md) | Integer conversion and Python output objects |
| Read a large stream of packed keys | [Rust KeyBuffer and Python Set.from_byte_chunks](docs/guides/inventory.md#read-raw-keys-in-chunks) | Sorting retains the input keys in memory |
| Find exactly which combinations a test log missed | [Coverage in Rust and Python](docs/guides/coverage.md) | Rule complexity and the number of missing examples requested |
| Batch edits and move a wide set between Python and Rust | [Bulk input and snapshots](docs/guides/inventory.md) | Sorting, validation and an experimental snapshot format |
| Query portable Roaring bytes in place | [Rust views](docs/guides/rust.md#portable-roaring) or [Python RoaringView](bindings/python/README.md#portable-roaring) | Validate once, keep the bytes alive and budget a bucket index for 64 bits |
| Reopen a compressed inventory | [Rust InventoryIndex or Python Set.open](docs/guides/inspect.md) | Keep the encoded file and a bounded index in memory |
| Convert portable Roaring bitmaps | [Rust](docs/guides/rust.md#portable-roaring) or [Python](bindings/python/README.md#portable-roaring) | Conversion materializes members within explicit limits |

## When would I choose CRoaring?

Keep [CRoaring](https://github.com/RoaringBitmap/CRoaring) for fast in-place
edits on a 32- or 64-bit bitmap. You can now exchange portable 32-bit
and unsigned 64-bit bitmaps directly with SultanSet. Use SultanSet when
you also need wide keys, symbolic rules or compact immutable inventories.
Snapshots and store files still have their own formats.

For **repeated 32-bit intersection counts**, benchmark SultanSet's read-only
Rust index, `Prepared32`. On one shared Windows x64 host it beat ordinary CRoaring
on [65 of 80 census pairs](docs/evidence.md#intersection-counts)
with the default build and 71 with opt-in x86-64 `simd`. Both indexes
were already built. CRoaring won all eight irregular sparse pairs against
the default build in a [separate trial](docs/guides/choosing-sultanset.md#repeated-32-bit-counts).
For everyday Python membership, start with the built-in `set`.
SultanSet makes a stronger case when you want compact wide keys,
a bounded complement or a direct count against a symbolic rule.
For a batch of Python integers, use `seen.contains_integers(probes)`
to get one Boolean per probe, in order.

## Start with 0.2.0

### Python

Install the [PyPI wheel](https://pypi.org/project/sultanset/0.2.0/) in a
fresh virtual environment with CPython 3.11–3.14. See the
[supported platforms](bindings/python/README.md#installation).

```sh
python -m pip install --only-binary=:all: sultanset==0.2.0
```

### Rust

Add the [in-memory library](https://crates.io/crates/sultanset/0.2.0)
to your project with Rust 1.88 or newer.

```sh
cargo add sultanset@=0.2.0
```

For [SQLite storage](https://crates.io/crates/sultanset-store/0.2.0),
run `cargo add sultanset-store@=0.2.0` with Rust 1.89 or newer and a C
compiler. Browse the API docs for [the core](https://docs.rs/sultanset/0.2.0/sultanset/)
and [the store](https://docs.rs/sultanset-store/0.2.0/sultanset_store/).

### Python from a checkout

To build the in-memory library from source, run these commands from the
repository root in a fresh virtual environment with CPython 3.11–3.14,
stable Rust and a native linker.

```sh
python -m pip install ./bindings/python
python -I bindings/python/labs.py
```

### Rust from a checkout

The core requires Rust 1.88 or newer. The optional SQLite store needs
Rust 1.89 or newer and a C compiler.

This example uses consecutive IDs under a shared prefix, so its buffer
sizes differ from the scattered flags above.

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example adaptive
```

For an application next to the cloned `sultanset` directory, add the
following to its `Cargo.toml`. Omit the second dependency for memory-only use.

```toml
[dependencies]
sultanset = { path = "../sultanset/crates/sultanset" }
sultanset-store = { path = "../sultanset/crates/sultanset-store" }
```

The [source ZIP guide](RELEASE.md) covers the separate archive layout.
For example, the domain below admits just the integers 0 through 9.

```rust
use sultanset::{AdaptiveSet, Domain, Error};

fn main() -> Result<(), Error> {
    let ids = AdaptiveSet::from_u64(Domain::with_len(4, 10)?, [7, 2, 7])?;
    assert!(ids.contains_u64(7)?);
    assert_eq!(ids.count_below(7)?, 1.into());
    assert_eq!(ids.select(1), Some(vec![7]));
    Ok(())
}
```

In [Python](bindings/python/README.md), use familiar operators on immutable
sets with the same domain. The length tells complement where to stop.

```python
from sultanset import Set

ids = Set([7, 2, 7], width=4, length=10)
admins = Set([2, 9], width=4, length=10)
assert list(ids) == [2, 7]
assert list(ids & admins) == [2]
assert list(ids | admins) == [2, 7, 9]
assert list(ids - admins) == [7]
assert (~ids).cardinality() == 8
```

## Explore further

- [Rust examples, algebra and snapshots](docs/guides/rust.md)
- [Local storage, recovery and change files](docs/guides/store.md)
- [Comparisons and limits](docs/guides/choosing-sultanset.md) and [reproducible experiments](experiments/qualification/README.md)
- [Build and verify release archives](docs/guides/rust.md#build-the-source-and-crate-archives)
- [Engineering record](mra/README.md) and [architecture](mra/architecture/ARCH_exact-sets.md)
- [Evidence and counterexamples](docs/evidence.md)
- [Cite the software](CITATION.cff)

## Why SultanSet?

The name grew out of an appreciation of *One Thousand and One Nights*
and the wonder of finding something far larger on the inside than it
looks from the outside.

In [the story of Prince Ahmed and Pari Banou](https://www.gutenberg.org/cache/epub/8599/pg8599.html#id00300),
the sultan asks his son for a remarkable tent.

*Folded, it fits in the palm of your hand. Unfolded, it makes room for everyone.*

Another inspiration was the ingenuity of mathematicians in the medieval
Islamic world. [Al-Khwarizmi](https://mathshistory.st-andrews.ac.uk/Biographies/Al-Khwarizmi/)
wrote about Hindu-Arabic numerals. His name gave us the word *algorithm*,
and the title of his book on solving equations gave us *algebra*.

## License

SultanSet is available under the [MIT License](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option.
See [LICENSE](LICENSE) for contribution terms. The vendored MRA standard
has its own [release and license notice](mra/_standard/REF_mra-release.md).

SPDX-License-Identifier: MIT OR Apache-2.0
