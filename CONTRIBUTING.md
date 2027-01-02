# Contributing to SultanSet

The [engineering record](mra/README.md) explains design choices and links
to the corresponding tests. For a representation change, follow the
[review playbook](mra/playbooks/PLAYBOOK_representation-changes.md).

Start with the [tour](docs/guides/tour.md). Run commands from the
repository root. Each Rust crate has its own lockfile. The store needs a
C compiler. Use a current stable Rust toolchain and CPython 3.11+.

```sh
cargo test --locked --release --all-features --manifest-path crates/sultanset/Cargo.toml
cargo test --locked --release --all-features --manifest-path crates/sultanset-store/Cargo.toml
python -m pip install ./bindings/python
python -I -B -m unittest discover -s bindings/python/tests
```

Install Python into a fresh virtual environment. Rebuild the extension
after Rust changes. Run Cargo fmt and Clippy for each changed crate.
From each Rust crate directory, run these CI checks with rustdoc warnings
and missing documentation treated as errors.

```sh
cargo fmt --check
cargo clippy --locked --all-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings -D missing-docs" cargo doc --lib --locked --no-deps --all-features
```

In PowerShell set `$env:RUSTDOCFLAGS="-D warnings -D missing-docs"` before
running the final Cargo command. Return to the repository root.
For packaging changes run `python -B -m unittest discover -s tools` after
committing locally. Archive tests read Git objects.

Include a small reproducer, the intended result and a regression test.
For set operations, specify the width, declared length and behavior at
both ends of the domain. Check an independent model on a small domain.
Keep expensive maintenance under caller control.

For performance claims report the baseline, input distribution and seed,
hardware, compiler flags, costs included, and a case where the change
does poorly. Separate bytes on disk from live allocations. Keep raw
outputs separate from [evidence summaries](docs/evidence.md). Preserve existing
experiments and keep unrelated work separate.

## Release qualification

Branch pushes and pull requests run the standard checks. A push to a
`validation/` branch or a manual run of both Rust and Python CI exercises
the full matrix. Use the same commit for both. Verify the commit, job
results and checksums before accepting the candidate archives. Neither
CI workflow publishes packages. A separate manual workflow handles
[publication to PyPI](mra/playbooks/PLAYBOOK_release.md#publish-the-packages).

- [Release checklist](mra/playbooks/PLAYBOOK_release.md) covers the
  candidate archives, registry order and clean installation checks.
- [Rust](.github/workflows/rust.yml) tests both crates with default and
  all features on Windows and Linux x64, plus macOS and Linux ARM64
  in full runs. It also tests the 32-bit Windows core and checks the
  minimum Rust versions on Linux.
- [Python](.github/workflows/python.yml) builds 16 wheels in a full run
  from one source distribution, for CPython 3.11 through 3.14 on the
  same four platforms. Each installed wheel runs the tests and examples.
- On each platform Rust and CPython 3.13 write separate snapshots. Both
  readers on every platform check all eight writers. Keep these fixtures
  separate from the candidate archives.

To reproduce one pair locally, install the wheel, choose a new output
directory and run from the repository root.

```sh
python -I -B tools/snapshot_exchange.py write target/outgoing/python
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --features snapshots --example snapshot_exchange -- read target/outgoing/python
cargo run --locked --release --manifest-path crates/sultanset/Cargo.toml --features snapshots --example snapshot_exchange -- write target/outgoing/rust
python -I -B tools/snapshot_exchange.py read target/outgoing/rust
```

Measure [performance](experiments/qualification/README.md) separately on
controlled hardware. Keep the baseline and candidate on the same host
with the same affinity, compiler, features and input hashes. Reverse
their order for a second pass and report interference or unstable results.

Use the [private reporting instructions](SECURITY.md) for sensitive issues.
The project is dual licensed under MIT OR Apache-2.0.
