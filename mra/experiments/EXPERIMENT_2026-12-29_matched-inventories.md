---
title: Equal pairwise counts lead to different masks
type: experiment
system: sultanset
status: complete
date: 2026-12-29
description: Replays two 1,024-bit inventories and checks a restricted buffer minimum on 203 deterministic partitions.
---

# What the switch counts leave out

Can the number of times each switch is on, plus all pairwise counts,
tell us which switches to keep in a bitmap index? The answer is no
for the following family of masks.

## Reproduce

Use a 64-bit build of the [Python extension](../../bindings/python/README.md#build-from-the-full-repository)
from this checkout. Run from the repository root with assertions enabled.

```sh
python -I -B bindings/python/labs.py
python -I -B experiments/structure/matched.py
```

The [generator and exhaustive check](../../experiments/structure/matched.py)
use no random draws. The observations below used Windows x64, CPython
3.13.18 and a 0.2.0 wheel built from the source distribution.
The replay script has SHA-256
`af1e4e99f73af57393ce71ec6d97d9d59428445742cc8f9107cf76747002fc37`.
Expect `equal counts incl diagonal 524800`, `minimum attained 203 of 203`
and `prefix prices 877 vs 12992`. See the independent
[Rust regression tests](../../crates/sultanset/tests/m16_selection.rs).
A change in either direction should trigger review of this baseline.
A different encoding could beat the restricted family.

## Two inventories

The universe is all unsigned 1,024-bit integers. Each inventory contains
the 4,096 keys obtained by placing a row number's twelve bits at
positions 0, 80, …, 880, then setting positions 1, 2 and 3 as follows.
All other positions are zero. These positions are integer shifts from the least significant end.
The public rule API instead numbers live bits from the most significant end.

Pair row i with row 4095 − i. On the first twelve pairs, assign the
three-bit codes 0, 3, 5 and 6 to three pairs each in inventory A.
In B flip the low bit of each of those codes. Use zero for both
inventories on the remaining pairs.

Each triple of even parity occurs six times in the 24 selected rows of A.
Each odd triple occurs six times in B. The three switches have identical
single and pair counts in both. Within each row pair, every one of the
twelve base switches is on exactly once. This preserves the mixed pair
counts too. The script checks all 524,800 counts including the diagonal.

| Inventory | Rows with all three on | First missing matching key | Best free rare bits | Retained bytes |
|---|---:|---:|---:|---:|
| A | 0 | 14 | 0 | 3,712 |
| B | 6 | 14 | 1 | 4,224 |

The [coverage example](../../bindings/python/labs.py) asks for the count
and first missing key. Both inventories also round-trip in sorted order
and intersect the odd-parity rule in exactly 2,048 members.

## Price the alternatives

Keep the twelve base positions. Let t rare positions vary, fix the rest
to zero and store each of the e rows violating that mask as a full key.
All rare positions share a word already needed for the base. The studied
price in bytes is

```text
128 + 12 × 64 + 128 × e
    + min(512 × 2^t, (4096 − e) × ceil((12 + t) / 8))
```

The terms pay for a template, gather records, exceptions, and either
occupancy bits or packed projected codes. With no rare bits free, A
has 18 exceptions and B has 24. Freeing one bit leaves 18 exceptions
in both. For A the larger bitmap buys nothing. For B it saves six full
keys at a cost of 512 extra bitmap bytes, a net saving of 256 bytes.
No choice based only on the shared counts can minimize this price for
both inventories.

## A separate stress test

Partition six rare switches at positions 1 through 6 into groups.
Each group is on for its own block of 24 rows. Across all 203 partitions,
the program checks every subset of free rare positions, reconstructs the
keys under a minimizing mask, and compares the selected buffer size.
The default selector attained the restricted minimum on all 203 inputs.
A separate shortcut priced 877 prefixes against 12,992 exhaustive choices.
These counts describe the experimental check, not the number of decisions
made by the production selector.

The comparison excludes temporary storage, Python objects, allocator
overhead, file framing and query time. It establishes no optimality over
other masks, layouts or inputs. See the [evaluation guide](../../docs/evidence.md)
for workloads that favor other choices.
