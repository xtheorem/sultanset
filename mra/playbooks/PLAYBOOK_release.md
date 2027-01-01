---
title: Qualify and publish SultanSet
type: playbook
system: sultanset
status: active
date: 2027-01-01
description: Check one revision across the Rust and Python packages and verify the public installations.
---

# Qualify and publish SultanSet

## Before tagging

1. Start from a clean checkout. Record `git rev-parse HEAD` and check
   `git status --short`. Review the public history, package file lists,
   [security contact](../../SECURITY.md), [changelog](../../CHANGELOG.md)
   and [software citation](../../CITATION.cff). Check registry names and
   publisher access again before the first upload.
2. Run `python -B -m unittest discover -s tools` with Python 3.12 or newer.
   Review the [release notes](../../RELEASE.md) and the package READMEs
   as users will see them. Compare dependency notices with the output of
   [the notice generator](../../tools/python_notices.py) in a disposable
   checkout after fetching the locked Python build dependencies.
3. Review dependency advisories for all tracked Cargo lockfiles. For 0.2.0,
   `cargo tree --locked --manifest-path crates/sultanset/Cargo.toml -i fxhash`
   traces `fxhash 0.2.1` through `biodivine-lib-bdd 0.6.3`.
   [RUSTSEC-2025-0057](https://rustsec.org/advisories/RUSTSEC-2025-0057.html)
   reports that maintenance has stopped. Recheck upstream and record the
   decision on this dependency before publishing.
4. Run [both full workflows](../../CONTRIBUTING.md#release-qualification)
   on the same commit. Check the actual run SHAs and all matrix jobs.
   If a merge created a new commit, qualify that commit before tagging it.
5. Download `sultanset-rust-candidate` and `sultanset-python-candidate` into
   separate directories. Check the Rust source ZIP's top-level `REVISION`
   and the Python candidate's `REVISION` against the full commit ID.
   Run `sha256sum --check SHA256SUMS` in the Rust version directory and
   `sha256sum --check ../SHA256SUMS` in the Python candidate's `dist/`.
   From the checkout, run
   `python -B tools/check_python_dist.py PATH_TO_DIST --release-matrix`
   and `python -m twine check --strict "PATH_TO_DIST/*"` with the actual
   path. Expect one source distribution and 16 wheels.
6. Rehearse the Python install in a new environment with
   `python -m pip install --no-index --no-deps --only-binary=:all: --find-links=PATH_TO_DIST sultanset==0.2.0`.
   Run the [installed-package tests](../../CONTRIBUTING.md#contributing-to-sultanset).
   If rehearsing on TestPyPI, use a separate publisher and the same files.

## After the release decision

For 0.2.0, tag the qualified commit `v0.2.0` and run the
[tagged archive check](../../docs/guides/rust.md#build-the-source-and-crate-archives)
before pushing the tag. Keep the GitHub release in draft until the
installations below work. Stop on a failed verification and check which
versions and files are already public before retrying.

1. From the tagged checkout, run
   `cargo publish --dry-run --locked --manifest-path crates/sultanset/Cargo.toml`.
   Review the output before repeating without `--dry-run`. Wait for
   crates.io to serve the core. Then run
   `cargo publish --dry-run --manifest-path crates/sultanset-store/Cargo.toml`
   and review the resolved core version before publishing the store.
   The local archive test substitutes a packaged core for this registry
   lookup. The binding crate in `bindings/python` stays private to the build.
2. Upload only the checked Python `dist/` contents to PyPI. Keep the
   checksum and revision files outside it. Preserve the original wheels
   and source distribution through the upload.
3. In a fresh Rust binary project, run `cargo add sultanset@=0.2.0` and
   `cargo add sultanset-store@=0.2.0`, then build and run the
   [first Rust example](../../README.md#rust-from-a-checkout).
   In a new virtual environment outside the checkout run
   `python -m pip install --only-binary=:all: sultanset==0.2.0` and try
   the [Python example](../../bindings/python/README.md#first-set).
4. Check both docs.rs builds and all three registry pages. Publish the
   GitHub release with the verified source ZIP and matching checksums.
   Update the README, changelog and citation with confirmed availability,
   version and release date. Link registry and documentation badges only
   once their targets exist.
