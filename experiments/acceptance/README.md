# Local acceptance run

Build the current [Python binding](../../bindings/python/README.md#build-from-the-full-repository).
Run these commands from the root on Windows and Linux, with an empty
`CARGO_TARGET_DIR` environment setting and a dedicated output directory.
Use the same sources on both hosts. Preserve UTF-8 output and replace HOST
with windows or linux. Both Cargo runs must succeed.

```sh
cargo test --release --locked --all-features --manifest-path crates/sultanset/Cargo.toml > HOST.log 2>&1
cargo build --release --locked --all-features --manifest-path crates/sultanset/Cargo.toml --example exchange
python -B -m unittest discover -s bindings/python/tests
```

Put the two logs together and run the following with the corresponding
platform executable (append .exe on Windows).

```sh
python -B experiments/acceptance/replay.py crates/sultanset/target/release/examples/exchange windows.log linux.log
```

The [Python driver](replay.py) combines the observed successful
unit and integration test names qualified by Cargo target. The required
matrix is every observed test on both platforms. A test absent from both
logs cannot be detected. Doctests and ignored cases are excluded. The
script compares exact counts and up to 100 witnesses to an independent
Python enumeration, then withholds every eleventh task to exercise gaps.

It also runs the [Rust reader and writer](../../crates/sultanset/examples/exchange.rs)
in a temporary directory. Each language generates the same finite set
and symbolic parity independently. Both readers verify the other writer.
For the separate file access control, pass the same stable file to
`python -B experiments/acceptance/file_access.py PATH`. This times a
whole file read and read-only mapping with CRC verification, twice each.
Neither operation by itself validates a set.
