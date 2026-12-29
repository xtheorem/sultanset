# Five ways to try SultanSet

Start in the source root. Rust needs only the core crate for the first
three examples and the last. For Python, [build the extension](../../bindings/python/README.md#build-from-the-full-repository).
The fourth example uses Python and starts with a small sample.

## 1. The Sultan’s Tent

How many inputs have an odd number of set bits? Flipping the last bit
pairs each even input with exactly one odd input.

```python
from sultanset import Set

valid = Set.odd_parity(width=1024)
assert valid.cardinality() == 2**1023
assert valid.first(4) == [1, 2, 4, 7]
```

The [Rust version](../../crates/sultanset/examples/flags.rs) also tests
an actual inventory against that rule. Try changing the twelve flag
positions. Diagram costs depend on the rule and variable order.

## 2. The missing test

```sh
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --example labs
python bindings/python/labs.py
```

Each program constructs two exact logs, asks how many tests set bits
1, 2 and 3 together and requests one missing key. The result on x64 is

```text
Lab A  covered 0  first missing 14  buffer bytes 3712
Lab B  covered 6  first missing 14  buffer bytes 4224
```

The key 14 switches on just those bits. Neither lab tried that
particular key. Lab B tried the triple with other switches on.
Change the requirement from 7 to 6 in the [Python](../../bindings/python/labs.py)
or [Rust](../../crates/sultanset/examples/labs.rs) example and update
the checks. Which lab exercised that pattern?

[Check every pair count](../../experiments/structure/matched.py) or
[define your own fields](coverage.md). For an application with real
data, [find missing Unicode tests](../../experiments/acceptance/emoji.md).

## 3. The shape of information

```python
from sultanset import Set

keys = [sum(((i >> b) & 1) << (80*b) for b in range(12)) for i in range(4096)]
for extra in ([], [1 << 1000]):
    stock = Set(keys + extra, width=1024)
    assert list(stock) == keys + extra
    print(stock.layout, stock.retained_bytes)
```

The outlier adds 128 bytes to the retained Rust buffers on the tested
x64 build. [Run the Rust example](../../crates/sultanset/examples/flags.rs)
or [inspect the other choices](inspect.md). Try moving one flag in
every row instead. The number of members alone cannot price a layout.

## 4. Ten million giants

How much can a file save when the keys have little structure? Try the
[round-trip experiment](../../experiments/structure/snapshot_size.py).
It starts with 4,096 draws, prints the seed and removes its temporary file.

```sh
python -I -B experiments/structure/snapshot_size.py
```

With the [documented seed](../evidence.md#ten-million-keys), 4,096 keys
took 524,288 raw bytes and 524,306 snapshot bytes. The file was **larger**.
For ten million draws with that seed, the snapshot saved less than 1%.
Compare this with the twelve-flag example before choosing a storage budget.

## 5. The predictable machine

```python
from sultanset import FixedSet

options = dict(width=1024, capacity=4096, layout="regional")
print(FixedSet.required_bytes(**options))
live = FixedSet(**options)
live.add(14)
assert 14 in live
live.discard(14)
assert 14 not in live
```

In Rust, [supply the two buffers yourself](evolution.md#group-slot-numbers-into-blocks).
The index can move slot numbers and update its directory within the
reserved storage. Budget separately for Python, output, stack and
first-touch costs. An allocation bound gives no deadline guarantee.
