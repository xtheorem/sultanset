# Finding what a log has missed

You have a list of rows that ran and a rule for the rows that should have.
Describe the fields, state the rule and ask for the gap. SultanSet counts
it exactly and lists the first missing rows. It never writes out the whole
rule, which can cover more rows than any machine could store.

## Python

```python
from sultanset import Schema, Set

schema = Schema({
    "os": ["linux", "mac", "windows"],   # one of these labels
    "ipv6": bool,                        # one bit
    "retries": 4,                        # unsigned integer, 4 bits
    "seed": 64,                          # unsigned integer, 64 bits
})
need = schema.require(
    {"os": "linux"},                             # every row on Linux
    {"retries": range(4), "seed": range(1000)},  # and these on any system
    exclude=[{"os": "windows", "ipv6": True}],
)

log = [schema.key({"os": "linux", "ipv6": False, "retries": 0, "seed": s})
       for s in range(500)]
stock = Set(log, width=schema.width)

report = need.coverage(stock)
assert report.covered == 500
assert report.missing == 590295810358705663212

gaps = need.first_missing(stock, 100)
assert schema.row(gaps[0]) == {"os": "linux", "ipv6": False, "retries": 0, "seed": 500}
```

## Rust

The same rule, from the [runnable example](../../crates/sultanset/examples/coverage.rs):

```rust
let need = schema.require_except(
    [
        Case::new().choice("os", "linux"),
        Case::new().range("retries", 0..=3).range("seed", 0..1000),
    ],
    [Case::new().choice("os", "windows").flag("ipv6", true)],
)?;
let report = need.coverage(&stock)?;
let gaps = need.first_missing(&stock, 100)?;
```

`stock` is an `AdaptiveSet` or a `Set`. The
[Python twin](../../bindings/python/coverage_example.py) prints the same lines.

## How a rule reads

- **A case is an "and".** Every field it names must match. A field it leaves
  out accepts any valid value. An empty case requires every valid row.
- **Several cases are an "or".** Overlaps count once.
- **Exclusions win** over every case.
- **Labels are positions.** Three labels take two bits. The fourth pattern
  is not a row, so it is never required. If the log contains it, it counts
  as extra.

A rule with no cases is an error. Otherwise a mistake that built an empty
list would report full coverage.

## What comes back

| Count | Meaning |
| --- | --- |
| `required` | Rows the rule asks for |
| `covered` | Required rows in the inventory |
| `missing` | Required rows absent from it |
| `extra` | Inventory members the rule does not ask for |

Rows come back as keys in ascending order, sorted by the first field, then
the next. `schema.row(key)` decodes one.

## When a request is refused

| You see | What to do |
| --- | --- |
| `OverflowError` in Python, `OutputLimit` in Rust, from `missing` | More rows are missing than your limit. Use `first_missing` or raise the limit. |
| `MemoryError` in Python, `RuleTooLarge` in Rust | The cases overlap in too many ways. Put fields that appear together next to each other, or split the cases into several requirements. Counts from separate requirements can overlap, so do not add them. |
| `MemoryError` in Python, `TooManyRanges` in Rust | The inventory is itself a rule and both sides are fragmented. Use a finite inventory or narrow the rule. |
| `ValueError` in Python, `WrongDomain` in Rust | Build the inventory with the schema's width and length. |

## Order fields for speed

Put the fields your rule pins down first and the ones it leaves open last.
Rows that vary only in the last fields then form one long range, which is
counted without visiting its members. A flag pinned *after* a wide open
field breaks that range into single rows. The implementation reuses endpoint buffers, probes short runs directly and
can combine repeated low-bit patterns into a mask and merge required
keys with an ordered inventory. Field order still matters. Finding a
late gap can still require testing millions of rows. Use `coverage`
when you only need totals and `first_missing` for examples.

### When the low field changes the answer

For a log of two million consecutive seeds with a required low flag,
the [Windows trial](../../experiments/coverage/m27.csv) cut the time to count coverage by a factor of about 5.7
and to find the first gap by about 5.1 on the automatically chosen bitmap.
The direct predicate scan took 8.42 ms, compared with 10.45 ms for the
automatic layout and 6.82 ms for packed keys.
With an eight-bit field pinned to one value, sorted lists took 1.3 to
1.5 times as long to count as before. A [later replay](../../experiments/coverage/m27_release_review.csv)
found a slowdown of up to 2 times on the packed list in two rounds.
Both runs shared the host with other work.
[Replay your case](../../experiments/coverage/m27_README.md) before
changing a schema for speed.

## When something simpler is better

- **A few thousand rows:** a loop and a Python `set` are enough.
- **You only need a count and already have a hash set.** Compare a direct
  scan with the cost of building and querying a separate index. Include
  both clustered and fragmented rules in the comparison.
- **Rules that compare fields**, such as `start < end`, are not supported.

A key holds at most 1,024 bits and one field at most 128. Split a wider
value, such as a 256-bit hash, into two fields.
