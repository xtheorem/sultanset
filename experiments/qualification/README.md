# 0.2.0 qualification evidence

Run from the repository root. Use new output paths. These records capture
the review candidates on one shared Windows x64 host. No run isolated CPU
frequency or scheduler activity. Do not pool costs across harnesses.

## Prepare a checkout

Use Rust with Cargo, a C compiler, and CPython 3.13 for the recorded
comparisons. The challenge fixes Unicode 15.1.0, so newer Unicode
tables will be rejected. The Windows edit comparison uses uv to
install its pinned dependency psutil 7.2.2. From the repository root
with network access, prepare the caches and the output directory.

```powershell
python -c "from pathlib import Path; Path('target').mkdir(exist_ok=True)"
cargo fetch --locked --manifest-path experiments/qualification/Cargo.toml
cargo fetch --locked --manifest-path experiments/edits64/Cargo.toml
cargo fetch --locked --manifest-path experiments/prepared32/Cargo.toml
```

Run only the fetches needed for the selected trial. The first uv run
may download Python and psutil. For the installed package comparison,
[build the extension](../../bindings/python/README.md#build-from-the-full-repository)
in a clean environment.

## Differential verification

```powershell
$seed = python -c "import secrets; print(secrets.randbits(64))"
cargo run --locked --offline --release --manifest-path experiments/qualification/Cargo.toml -- 10000 $seed
```

Use 13378660664031719768 to replay the recorded 10,000 cases. The
[driver](src/main.rs) compares masked and exceptional inventories
against ordered byte keys in a BTreeSet. Widths include non-byte
boundaries and 1,024 bits. Eligible cases exercise prepared indexes,
symbolic operations, round trips and mutations with a recomputed
checksum. The release profile retains overflow checks and assertions.

## Boundary regressions

```powershell
$manifest = 'experiments/qualification/Cargo.toml'
cargo test --release --locked --offline --manifest-path $manifest --test boundaries
cargo test --release --locked --offline --manifest-path $manifest --test boundaries --no-default-features
cargo test --release --locked --offline --manifest-path $manifest --test boundaries --target i686-pc-windows-msvc
```

The [six tests](tests/boundaries.rs) use the public API. The experiment
enables SIMD by default to match the original trial. The library keeps
it optional. The last command needs the Windows 32-bit target. For a
packaging recheck copy this experiment to a temporary root under
`experiments/qualification`, unpack the reviewed core crate there as
`crates/sultanset` alongside `experiments`, and run from that root.
Keep its original lockfile. No checkout or registry dependency on
SultanSet is needed in that temporary root.

## Full-width 64-bit batches

```powershell
$seed = python -c "import secrets; print(secrets.randbits(64))"
cargo run --release --locked --offline --manifest-path experiments/edits64/Cargo.toml --bin scale -- $seed >target/scale.csv 2>target/scale.log
```

Pass 6677535141015675669 for [the recorded run](scale.csv).
The [worker](../edits64/src/bin/scale.rs) emits one 64-bit key for
each of the first ten billion intervals of length 2^30. Its low 30
bits come from the SplitMix64 finalizer applied to a counter with the
recorded random offset. Intervals are disjoint and ordered. This avoids
sorting and collision costs. Each batch owns 100 million keys. Drop it
before building the next. These are separate sets in a full u64 universe.

Time generation and validation of already sorted bytes separately.
Check cardinality, then 1,025 positions per batch including both ends
for hit, neighboring miss, exclusive rank and zero-based selection.
The input capacity excludes other allocations. Batch zero additionally
clones the buffer and compares an adaptive import by a full intersection.
The recorded adaptive import chose Packed with 800,000,000 retained
bytes in 453.5976 ms. That check and the copy are outside the CSV times.

## Competitive replays

```powershell
uv run --python 3.13 experiments/edits64/run.py target/edits.csv --replay experiments/edits64/release-011.csv
python -B experiments/prepared32/run.py target/challenge.csv --simd --challenge --seed 4367349016311200819
python -B experiments/prepared32/compare.py experiments/qualification/challenge-simd.csv target/challenge.csv
python -B experiments/prepared32/run.py target/portable.csv --challenge --seed 4367349016311200819
python -B experiments/prepared32/compare.py target/portable.csv target/challenge.csv
```

[Edit traces](edits.csv) replay all 850 rows in original order with
the [previous release](../edits64/release-011.csv) seeds and digests.
The [CPU challenge](challenge-simd.csv) used a [fresh draw](challenge-simd.json)
from the [prepared index protocol](../prepared32/README.md). Python
3.13.18 and Unicode 15.1.0 were used on Windows. Omitting the seed draws
from system entropy. Use pair 2 through 9 for the sparse jitter subtotal.
The [portable](final-portable.csv) and [SIMD](final-simd.csv) replays
used the same seed, interpreter and Unicode version after hardening.
Compare them directly with the last command using those two paths.
For the published subtotals, run `python -B experiments/prepared32/summary.py --reported`.
It compares the median nanoseconds per count for the prepared and
ordinary CRoaring arms. Portable won 23 of 40 pairs and SIMD won 35.
Removing the ten punctured progressions leaves 13 and 25 wins out
of 30. Jitter pairs 2 through 9 alone give zero and five wins.

## Installed Python comparison

```powershell
python -I -B experiments/qualification/python_sets.py target/sets.csv
```

Use the interpreter of a clean wheel installation. Add
`--seed 7276490124217577622` for [this run](sets.csv). The script first
checks a random finite inventory against Python integers and sets at
every width from 1 through 1,024. It then compares three workloads.
Each uses 16,384 distinct members per side, 8,192 in common, 4,096
probes split equally between hits and misses. The shared prefix fixes
1,008 high bits. Scattered and uniform draw from the entire domain.
Each turn shuffles the tasks and arms. Divide each elapsed value by ten
to obtain nanoseconds per call. Take the median of eleven turns.
Build includes destruction. Ordered output materializes Python lists.
Python set intersection materializes a result to count it. SultanSet
can count directly. This compares caller tasks, with no claim about
equivalent internal work, resident memory or disk usage.
