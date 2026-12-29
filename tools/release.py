"""Verify local source and crate archives. No upload or tag changes."""
import argparse
import hashlib
import io
import os
import posixpath
import re
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target" / "release-check"
NAMES = ("sultanset", "sultanset-store")
LICENSES = ("LICENSE", "LICENSE-MIT", "LICENSE-APACHE")


def cargo(directory, *args):
    subprocess.run(["cargo", *args], cwd=directory, check=True,
                   env={**os.environ, "CARGO_TARGET_DIR": str(TARGET)})


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def check_links(files):
    for path, body in files.items():
        if not path.endswith(".md"):
            continue
        for link in re.findall(r"\]\(([^)]+)\)", body.decode("utf-8")):
            if link.startswith(("https://", "http://", "#", "mailto:")):
                continue
            target = posixpath.normpath(posixpath.join(posixpath.dirname(path), link.split("#")[0]))
            if target not in files:
                raise ValueError(f"broken archive link in {path}: {link}")


def source_bundle(tmp, revision):
    # Leave the original, independently locked experiment trees alone.
    # git archive applies checkout conversions even for a committed tree.
    raw = git("-c", "core.autocrlf=false", "-c", "core.eol=lf",
              "archive", "--format=zip", revision, "--", "crates", "RELEASE.md", *LICENSES)
    with ZipFile(io.BytesIO(raw)) as archive:
        files = {p: archive.read(p) for p in archive.namelist()
                 if not p.endswith(("/", "/.gitignore"))}
    versions = set()
    for name in NAMES:
        prefix = f"crates/{name}/"
        package = tomllib.loads(files[prefix + "Cargo.toml"].decode())["package"]
        versions.add(package["version"])
        if package["name"] != name or package["license"] != "MIT OR Apache-2.0":
            raise ValueError(f"unexpected metadata for {name}")
        for license_name in LICENSES:
            if files[prefix + license_name] != files[license_name]:
                raise ValueError(f"{name} has a different {license_name}")
    version, = versions
    base = f"sultanset-{version}"
    files["README.md"] = files.pop("RELEASE.md")
    if not files["README.md"].startswith(f"# SultanSet {version}".encode()):
        raise ValueError("update RELEASE.md for the release version")
    files["REVISION"] = (revision + "\n").encode()
    files["Cargo.toml"] = b'[workspace]\nresolver = "3"\nmembers = ["crates/sultanset", "crates/sultanset-store"]\n'
    files["Cargo.lock"] = files.pop("crates/sultanset-store/Cargo.lock")
    files.pop("crates/sultanset/Cargo.lock")
    check_links(files)
    bundle = tmp / f"{base}-source.zip"
    with ZipFile(bundle, "w") as archive:
        for path, data in sorted(files.items()):
            info = ZipInfo(f"{base}/{path}")
            info.create_system = 3  # Unix metadata on every build host.
            info.external_attr = 0o100644 << 16
            archive.writestr(info, data, compress_type=ZIP_DEFLATED)
    with ZipFile(bundle) as archive:
        archive.extractall(tmp)
    return tmp / base, bundle, version


def consumer(directory, core, store, source, lock, patch=False):
    (directory / "src").mkdir(parents=True)
    (directory / "src/main.rs").write_bytes(source)
    manifest = f"""[package]
name = "release-smoke"
version = "0.0.0"
edition = "2024"

[dependencies]
sultanset = {{ path = "{core.as_posix()}", features = ["snapshots", "simd", "roaring"] }}
sultanset-store = {{ path = "{store.as_posix()}", features = ["change-files"] }}
"""
    if patch:
        # Cargo normalizes the path dependency to a registry dependency.
        # Supply the unpublished core from its actual unpacked archive.
        manifest += f'\n[patch.crates-io]\nsultanset = {{ path = "{core.as_posix()}" }}\n'
    (directory / "Cargo.toml").write_text(manifest, encoding="utf-8")
    shutil.copyfile(lock, directory / "Cargo.lock")
    cargo(directory, "run", "--offline", "--quiet")


def distribute(parent, version, revision, artifacts):
    """Publish a complete directory or verify an identical prior build."""
    parent.mkdir(parents=True, exist_ok=True)
    out = parent / f"{version}-{revision[:12]}"
    with tempfile.TemporaryDirectory(dir=parent) as folder:
        staged = Path(folder) / "release"
        staged.mkdir()
        sums = []
        for artifact in artifacts:
            dest = staged / artifact.name
            shutil.copyfile(artifact, dest)
            digest = hashlib.sha256(dest.read_bytes()).hexdigest()
            sums.append(f"{digest}  {dest.name}\n")
        (staged / "SHA256SUMS").write_text("".join(sums), encoding="ascii", newline="\n")
        if out.exists():
            if (out.is_symlink() or not out.is_dir()
                    or {p.name for p in out.iterdir()} != {p.name for p in staged.iterdir()}):
                raise FileExistsError(f"unexpected contents in release directory: {out}")
            for item in staged.iterdir():
                prior = out / item.name
                if prior.is_symlink() or not prior.is_file() or prior.read_bytes() != item.read_bytes():
                    raise FileExistsError(f"refusing to overwrite different release file: {prior}")
        else:
            staged.rename(out)
    return out


def check_tag(version, revision):
    tag = f"refs/tags/v{version}"
    try:
        tagged = git("rev-parse", "--quiet", "--verify", tag + "^{commit}").decode().strip()
    except subprocess.CalledProcessError as exc:
        raise ValueError(f"missing release tag {tag}") from exc
    if tagged != revision:
        raise ValueError(f"{tag} points to {tagged}, not {revision}")


def build(tmp, revision, require_tag=False):
    root, bundle, version = source_bundle(tmp, revision)
    if require_tag:
        check_tag(version, revision)
    cargo(root, "package", "--workspace", "--all-features", "--locked", "--offline")
    archives = []
    for name in NAMES:
        base = f"{name}-{version}"
        package = TARGET / "package" / f"{base}.crate"
        with tarfile.open(package) as archive:
            crate = root / "crates" / name
            sources = {p.relative_to(crate).as_posix() for p in (crate / "src").rglob("*.rs")}
            if name == "sultanset":
                sources.remove("src/main.rs")  # standalone research executable
            actual = {p[len(base)+1:] for p in archive.getnames()
                      if p.startswith(f"{base}/src/") and p.endswith(".rs")}
            if actual != sources:
                raise ValueError(f"source list mismatch in {name}: {sorted(actual ^ sources)}")
            for path in (*LICENSES, "README.md", *sorted(sources)):
                if archive.extractfile(f"{base}/{path}").read() != (crate / path).read_bytes():
                    raise ValueError(f"package mismatch in {name}/{path}")
            archive.extractall(tmp / "unpacked", filter="data")
        archives.append(package)
    smoke = git("show", f"{revision}:tools/consumer.rs")
    lock = root / "Cargo.lock"
    consumer(tmp / "use-source", *(root / "crates" / name for name in NAMES), smoke, lock)
    consumer(tmp / "use-packages", *(tmp / "unpacked" / f"{n}-{version}" for n in NAMES),
             smoke, lock, patch=True)
    # Copy the actual quick start into an application beside the extracted directory.
    example = tmp / "example"
    example.mkdir()
    (example / "src").mkdir()
    guide = (root / "README.md").read_text(encoding="utf-8")
    def snippet(language):
        return guide.split("```" + language + "\n", 1)[1].split("```", 1)[0]
    manifest = '[package]\nname = "quick-start"\nversion = "0.0.0"\nedition = "2024"\n'
    (example / "Cargo.toml").write_text(manifest + snippet("toml"), encoding="utf-8")
    (example / "src/main.rs").write_text(snippet("rust"), encoding="utf-8")
    shutil.copyfile(lock, example / "Cargo.lock")
    shutil.copytree(root, example / root.name)
    cargo(example, "run", "--offline", "--quiet")
    for name, demo in (("sultanset", "labs"), ("sultanset", "flags"), ("sultanset", "ergonomics"), ("sultanset", "adaptive"), ("sultanset", "inventory"), ("sultanset-store", "bulk")):
        cargo(root, "run", "--locked", "--offline", "--quiet", "-p", name, "--example", demo)
    cargo(root, "test", "--workspace", "--locked", "--offline", "--release",
          "--all-features", "--quiet")
    out = distribute(ROOT / "target" / "dist", version, revision, [bundle, *archives])
    print(f"Verified {revision} in {out}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--require-tag", action="store_true",
                      help="require the local release tag to resolve to HEAD before distribution")
    mode.add_argument("--review-tree", help="verify an explicit local Git tree without a release commit")
    args = parser.parse_args()
    if args.review_tree is not None:
        revision = args.review_tree
        if (len(revision) not in (40, 64) or any(c not in "0123456789abcdef" for c in revision)
                or git("cat-file", "-t", revision).strip() != b"tree"):
            parser.error("expected a full Git tree ID")
    elif git("status", "--porcelain", "--", "crates", "tools", ".gitattributes", "RELEASE.md", *LICENSES):
        raise SystemExit("Commit release inputs before packaging HEAD")
    else:
        revision = git("rev-parse", "HEAD").decode().strip()
    with tempfile.TemporaryDirectory() as folder:
        build(Path(folder), revision, args.require_tag)
