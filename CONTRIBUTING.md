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

Use the [private reporting instructions](SECURITY.md) for sensitive issues.
The project is dual licensed under MIT OR Apache-2.0.
