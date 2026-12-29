# One inventory, two ways to use it

Imagine a supplier sends 1,024-bit product IDs out of order, with repeats.
You need to count IDs in a window, save a copy for a colleague, then
answer repeated membership queries. Here the distinct IDs are every
third number from 0 through 12,285. The width stays 1,024 bits even
though these particular values are small.

## Try it from the repository root

Use a fresh filename. The Rust example refuses to overwrite a file.
[Build the Python package](../../bindings/python/README.md#build-from-the-full-repository)
in your environment before running the second command.

```sh
cargo run --release --locked --manifest-path crates/sultanset/Cargo.toml --features snapshots --example inspect -- inventory.ssnp
python bindings/python/inspect_example.py inventory.ssnp
```

[Python](../../bindings/python/inspect_example.py) checks that it produces
the same file as [Rust](../../crates/sultanset/examples/inspect.rs) and
checks all 12,288 probes against divisibility by three. Omit the filename
to run either example on its own.

## Start with the question

```python
from sultanset import Set

stock = Set([*reversed(range(0, 12288, 3)), 0, 3], width=1024)
assert stock.cardinality() == 4096
assert stock.range_count(30, 60) == 10
assert stock.intersection_count(Set.bit(1023, width=1024)) == 2048
print(stock.explain())
```

```rust
use sultanset::{AdaptiveSet, Domain, Rule, Set};

let domain = Domain::new(1024)?;
let stock = AdaptiveSet::from_u64(domain, (0..4096).rev().map(|i| 3*i).chain([0, 3]))?;
assert_eq!(stock.range_count(30..60)?, 10.into());
let odd = Set::rule(domain, Rule::Bit(1023))?;
assert_eq!(stock.intersection_count(&odd)?, 2048.into());
println!("{:?}", stock.explain());
```

The range includes 30 and excludes 60. Bit zero is the most significant
bit, so bit 1,023 selects odd IDs. The rule covers half the universe.
Only 2,048 IDs in this inventory match it. For larger input values, Rust
also accepts [full-width keys and byte buffers](rust.md).

## Tune only when it pays

```python
compact = stock.optimize(max_bytes=4 << 20)
lookup = compact.optimize(for_="membership", max_bytes=4 << 20)
assert compact == lookup == stock
```

```rust
use sultanset::adaptive::Goal;
let compact = stock.optimize(Goal::Space, 4 << 20)?;
let lookup = compact.optimize(Goal::Membership, 4 << 20)?;
```

On the tested 64-bit builds the initial bitmap retained 2,240 bytes.
The space policy recognized the progression and retained 160 bytes.
The lookup policy chose a bitmap again. Storing the 4,096 keys as
128-byte integers would take 524,288 bytes. These are buffer sizes.
They exclude process overhead. Layout choices can change.

Each call leaves the original usable. The 4 MiB budget counts this call's
input, temporary full keys and output buffers. Other sets you hold and
search scratch are outside it. A tight budget can leave the layout
unchanged. Measure conversion and your actual probes before switching.
A smaller layout can make lookups slower. The lookup policy cannot
guarantee a speedup or undo every previous choice.

## Query the saved file

```python
with Set.open("inventory.ssnp") as view:
    assert 57 in view and 58 not in view
    assert view.select(19) == 57
    assert view.count_below(58) == 20
    print(view.encoded_bytes, view.index_bytes)
```

```rust
use sultanset::snapshot::InventoryIndex;
let view = InventoryIndex::open("inventory.ssnp", Default::default())?;
assert!(view.contains_u64(57)?);
assert_eq!(view.select(19), compact.select(19));
```

Opening validates the entire finite inventory and keeps the encoded
file in memory. The file here took 8,256 bytes. The optional index
used an additional 1,406 bytes in memory. It is rebuilt on open.
Set `max_index_bytes=0` in Python to skip it. Repeated probes into
front-coded keys can then require long scans. The default limits are
64 MiB of encoded data and 1 MiB of index.

Use `Set.load` for algebra, iteration or symbolic snapshots. For existing
portable Roaring data use [RoaringView](../../bindings/python/README.md#portable-roaring).
For candidate prices and reasons at import time use the
[selection report](inventory.md). `explain()` describes what you have now.
