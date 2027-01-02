---
title: Qualify and publish SultanSet
type: playbook
system: sultanset
status: active
date: 2027-01-02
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
6. Activate a fresh virtual environment on a
   [wheel target](../../bindings/python/README.md#installation). From the
   repository root, replace `PATH_TO_DIST` with the verified candidate's
   `dist/` directory. Install once and test that wheel directly. Do not
   reinstall from the checkout between these commands.

   ```sh
   python -m pip install --no-index --no-deps --only-binary=:all: --find-links="PATH_TO_DIST" sultanset==0.2.0
   python -I -B -m unittest discover -s bindings/python/tests
   python -I -B bindings/python/example.py
   python -I -B bindings/python/labs.py
   ```

   If rehearsing on TestPyPI, use a separate publisher and the same files.

## After the release decision

For 0.2.0, tag the qualified commit `v0.2.0` and run the
[tagged archive check](../../docs/guides/rust.md#build-the-source-and-crate-archives)
before pushing the tag. Keep the GitHub release in draft until the
installations below work. Stop on a failed verification and check which
versions and files are already public before retrying.

### Publish the packages

1. From the tagged checkout, run
   `cargo publish --dry-run --locked --manifest-path crates/sultanset/Cargo.toml`.
   Review the output before repeating without `--dry-run`. Wait for
   crates.io to serve the core. Then run
   `cargo publish --dry-run --manifest-path crates/sultanset-store/Cargo.toml`
   and review the resolved core version before publishing the store.
   The local archive test substitutes a packaged core for this registry
   lookup. The binding crate in `bindings/python` stays private to the build.

   The candidate `.crate` files qualify the source ZIP. Cargo packages
   the tagged checkout again for publication. Git metadata such as
   `.cargo_vcs_info.json` can change the archive checksums. Download both
   registry packages and compare their unpacked sources, licenses, READMEs
   and dependency declarations with the qualified versions. Investigate
   unexpected differences before continuing.
2. Verify that the PyPI trusted publisher for `sultanset` names
   `xtheorem/sultanset`, workflow `publish-python.yml` and environment
   `pypi`. Restrict that GitHub environment to the `main` branch.
   Check the version, tag commit, artifact ID and archive SHA-256 in the
   [publish workflow](../../.github/workflows/publish-python.yml) against
   the qualified Python run. Update these together for each new release.
   Check the repository's Actions permissions before dispatch. If the
   PyPA action needs an exception, allow only the exact
   `pypa/gh-action-pypi-publish@<commit>` pinned in the workflow.
   Remove any temporary exception when the run finishes.
3. Once both Rust packages are verified, run **Publish Python distributions**
   on `main` with version `0.2.0`. The workflow verifies the pinned archive
   and uploads only the original `dist/` contents. Compare the filenames and
   SHA-256 hashes on PyPI with the candidate's `SHA256SUMS` before testing
   the public install.

### Verify public installs

1. In a fresh Rust binary project outside the checkout, run
   `cargo add sultanset@=0.2.0`. Copy the
   [ten-element domain example](../../README.md#rust-from-a-checkout)
   starting with `use sultanset::{AdaptiveSet, Domain, Error};` into
   `src/main.rs`. Run `cargo run` and check that all assertions pass.
2. In the same project, run `cargo add sultanset-store@=0.2.0 tempfile@3`.
   Replace `src/main.rs` with the
   [store example](../../crates/sultanset-store/README.md#create-and-reopen-a-store)
   and run `cargo run` again. It writes a key, syncs, reopens the database
   and checks that the key survived.
3. In a new virtual environment outside the checkout run
   `python -m pip install --only-binary=:all: sultanset==0.2.0` and try
   the [Python example](../../bindings/python/README.md#first-set).

### Publish the GitHub release

Check both docs.rs builds and all three registry pages. Use the verified
source ZIP from the full **Rust CI run** on the tagged commit. Keep the
local tagged build as an independent check. In the verified CI version
directory, create a checksum file covering only the ZIP.

```sh
sha256sum sultanset-0.2.0-source.zip > sultanset-0.2.0-source.zip.sha256
sha256sum --check sultanset-0.2.0-source.zip.sha256
```

Attach that ZIP and its `.sha256` file together. Keep the three-file
`SHA256SUMS` with the CI candidate. Update the README, changelog and
citation with confirmed availability, version and release date. Link
registry and documentation badges only once their targets exist.
