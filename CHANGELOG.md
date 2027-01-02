# SultanSet changes

## 0.2.0 · 2027-01-02

The [0.2.0 release](https://github.com/xtheorem/sultanset/releases/tag/v0.2.0)
includes [sultanset](https://crates.io/crates/sultanset/0.2.0) and
[sultanset-store](https://crates.io/crates/sultanset-store/0.2.0) on
crates.io and [sultanset on PyPI](https://pypi.org/project/sultanset/0.2.0/).

- Build an immutable inventory from unsigned keys up to 1,024 bits wide.
  Inspect the layout offers and their buffer costs. Opt into regional
  search for sets whose structure changes across the address space.
- Count tests matching a rule and retrieve missing examples in order.
  The [two-lab demonstration](docs/guides/tour.md) runs in Rust and Python.
- Use immutable and mutable sets, a builder, batched queries, coverage
  and snapshot I/O from Python. The SQLite store remains Rust-only.
- Exchange portable Roaring data over full 32- and 64-bit domains.
  Try reusable 32-bit indexes and optional SIMD for repeated intersections.
- Schedule compaction and reoptimization explicitly. Choose fixed storage
  where capacity and allocation control matter. Review
  [maintenance semantics](docs/guides/evolution.md) before enabling automation.
- Use the portable kernels on ARM64. On x86-64, the optional Rust
  `simd` feature checks CPU support at runtime. See the
  [evaluation guide](docs/evidence.md) for workloads and limits.

### Upgrade notes

Pin both Rust crates to the same release. The core requires Rust 1.88,
the store requires 1.89 and a C compiler, and Python requires CPython 3.11+.
Snapshot v2 remains experimental. Readers refuse v1. A restored adaptive
snapshot yields a packed inventory. Retain the source data and test
cross-version transfers. The selector compares feasible offers by logical
buffer bytes. It cannot guarantee the fastest queries or a global minimum.
See the [release guide](RELEASE.md) for API changes, formats and limits.

## 0.1.1 · Source milestone

Strengthened store validation and recovery safeguards, expanded ordered
numeric operations and improved diagram order handling.

## 0.1.0 · Source milestone

Introduced the in-memory Rust library and local SQLite store, with exact
wide keys, symbolic sets and bounded output.
