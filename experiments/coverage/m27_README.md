# M27 coverage workloads

[m27_bench.rs](m27_bench.rs) times counts and first missing rows of nine
rules on three layouts each: the importer's choice, a packed list and a
masked list. Each answer is compared with a hand-written generator and
predicate. The logs are synthetic, with fixed seeds. See the [coverage guide](../../docs/guides/coverage.md) for the tradeoffs.

| File | Contents |
| --- | --- |
| [m27_baseline.csv](m27_baseline.csv) | Library before M27 |
| [m27.csv](m27.csv) | Final library, alternating with the baseline by workload |
| [m27_repeat.csv](m27_repeat.csv) | Two more alternating rounds of `matrix` and `byte`, and one of `prefix`. Four were planned and stopped early |
| [m27_release_review.csv](m27_release_review.csv) | Two further rounds of selected workloads in reversed order |
| [m27_step1.csv](m27_step1.csv) | Intermediate library, before the search fallback, the bitmap word scan and the new range price |
| [m27_compare.py](m27_compare.py) | Pairs two result files |
| [m27_baseline.patch](m27_baseline.patch) | Restores the earlier library from the current sources |

Restore the baseline in a disposable copy of the repository, never in the
working tree. The copy must have its own `.git`, or lie outside any
repository. `git apply` skips paths outside the current directory of an
enclosing one. From the root of the copy, in Git Bash:

```sh
git apply --directory=crates/sultanset experiments/coverage/m27_baseline.patch
```

Applied to the final sources, it gave back the four measured baseline files
and removed `coverage/scan.rs`. Then, from the root of each copy, on Windows
with Git Bash:

```sh
export CARGO_TARGET_DIR=$PWD/target/m27/lib
cargo build --release --lib -j2 --manifest-path crates/sultanset/Cargo.toml
D=target/m27/lib/release
rustc --edition 2024 -O experiments/coverage/m27_bench.rs -o target/m27/bench.exe \
  --extern sultanset=$D/libsultanset.rlib -L dependency=$D/deps
target/m27/bench.exe holes > holes.csv   # no argument runs every workload
```

Alternate the two programs workload by workload, then pair the results:

```sh
python experiments/coverage/m27_compare.py experiments/coverage/m27_baseline.csv \
  experiments/coverage/m27.csv
```

Run one benchmark at a time. Parallel runs compete for memory bandwidth.

## Interpreting the two review rounds

The review compared cached release builds of the pre-change and
post-change implementations. Use the patch above for the earlier source
and the current checkout for the later one. The CSV identifies arms by
label, without binary hashes. This is a method replay, not a claim of
bit-identical builds. On Windows x64 with a shared Ryzen 9 5900XT the
baseline ran first in round one and second in round two. Each median
covers five single-threaded calls excluding import and rule compilation.
Background CPU samples ranged from 49% to 72%.

Run each implementation's executable with one workload name at a time,
for example `target/m27/bench.exe byte`. Compare the `packed_coverage`
medians within each round. The new path took 1.76 and 1.99 times as
long in this case. Repeat on an idle machine before generalizing.
