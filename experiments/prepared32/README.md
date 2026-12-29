# Full u32 intersection trial

All inputs are sorted, unique 32-bit unsigned integers. The expected
count is Python set intersection. Build Rust and the bundled CRoaring
with a working C toolchain. First run
`cargo fetch --locked --manifest-path experiments/prepared32/Cargo.toml`. Put both
[pinned census-income.zip and census1881.zip](https://github.com/RoaringBitmap/real-roaring-datasets/tree/929d8088817840f43ffaa8592b49373b5a2d43b2) in target/real-020. The runner verifies their hashes.

```powershell
python -B experiments/prepared32/run.py target/query.csv --stop 40
python -B experiments/prepared32/summary.py target/query.csv
python -B experiments/prepared32/run.py target/simd.csv --stop 40 --simd
python -B experiments/prepared32/summary.py target/simd.csv
python -B experiments/prepared32/run.py target/local-cpu.csv --stop 40 --native
python -B experiments/prepared32/summary.py target/local-cpu.csv
```

The default is a portable Rust release. Native means Rust code on
this build host only. CRoaring uses its own build and hardware dispatch
in both runs. These are deployment comparisons, with no attempt to force
a specific instruction set in C. Use the same compiler and environment
for both. No inherited Rust flags, C architecture overrides or wrappers.

Pairs use entries 2i and 2i+1. Indices 0–19 were used in development.
Indices 20–39 are a first check on additional lists in the same archives.
The controls in [run.py](run.py) use explicit arithmetic sequences,
including empty, singleton, disjoint, interleaved, very sparse, dense
and consecutive cases. Their disparate times make a pooled headline
misleading. The digest covers the concatenation of the sorted big-endian
buffers, split after four times the first member count.

[main.rs](src/main.rs) constructs all sets before timing warm operations.
The prepared arm counts two SultanSet indexes. Repeat calls the same
kernel. Reverse swaps inputs. Adaptive counts two ordinary SultanSet
inventories. The other three prepared arms use CRoaring, a separate
CRoaring pair with run optimization and Rust Roaring. Construction arms
start from the same borrowed native integer slices. They include both
builds, a single intersection count, and destruction. The conversion arm
starts with two existing adaptive sets and includes building two indexes
from them, counting and dropping those indexes.

Each row has eleven elapsed nanoseconds-per-call batch averages, rotating
and alternating arm order, and the median. Checks run on every arm before
timing and on the batch sum. The summary reports ratios per pair and sums
of medians grouped by ten adjacent pairs. To amortize conversion, compare
its incremental cost (conversion arm minus one prepared count) to the
positive difference between adaptive and prepared time. A zero or negative
saving cannot repay a positive conversion cost.

SultanSet bytes count heap buffer capacities for each operand, including
the directory. They exclude the fixed object, build temporaries and
allocator overhead. CRoaring columns sum its three container byte
statistics over both inputs before and after optional run optimization.
They exclude directory and object costs. They are **not** a comparable
resident memory measure. No energy, serialization or network costs
were measured.



To check the reported counts and amortization from the included CSVs
without downloading the census archives, run
`python -B experiments/prepared32/summary.py --reported`. For one
round of 80 equally used pairs, divide the sum of conversion costs
minus one prepared count per pair by the sum of adaptive times minus
prepared times. This models one index conversion per pair and ignores
sharing between pairs. It estimates 67.95 rounds for the default build
and 61.32 with SIMD. Native compiler tuning is a separate experiment.

For the synthetic control use the [challenge commands](../qualification/README.md#competitive-replays).
