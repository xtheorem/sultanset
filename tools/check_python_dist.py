"""Check local Maturin artifacts against this checkout. Never contact an index."""
import argparse
from base64 import urlsafe_b64encode
import csv
import re
from email.parser import BytesParser
from hashlib import sha256
from io import StringIO
from pathlib import Path
import tarfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
BINDING = ROOT / "bindings/python"
LICENSES = ("LICENSE", "LICENSE-MIT", "LICENSE-APACHE")
MODULE = ("__init__.py", "__init__.pyi", "py.typed")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def same(data, source):
    require(data.replace(b"\r\n", b"\n") == source.read_bytes().replace(b"\r\n", b"\n"),
            f"missing or different file {source}")


def metadata(payload, project, readme, artifact):
    meta = BytesParser().parsebytes(payload)
    for field, key in (("Name", "name"), ("Version", "version"),
                       ("Requires-Python", "requires-python"), ("License-Expression", "license"),
                       ("Summary", "description")):
        require(meta.get_all(field) == [project[key]], f"unexpected {field} in {artifact}")
    # The metadata writer may add a final blank line.
    description = meta.get_payload(decode=True).replace(b"\r\n", b"\n")
    require(description.rstrip(b"\n") == readme.read_bytes().replace(b"\r\n", b"\n").rstrip(b"\n"),
            f"README mismatch in {artifact}")


def check_record(archive, info):
    """Check payload integrity independently of a successful wheel installation."""
    record = info + "RECORD"
    files = [item.filename for item in archive.infolist() if not item.is_dir()]
    require(len(set(files)) == len(files), "duplicate wheel member")
    pending = set(files)
    for name, digest, size in csv.reader(StringIO(archive.read(record).decode("utf-8"))):
        require(name in pending, f"unexpected or duplicate RECORD row for {name}")
        pending.remove(name)
        if name == record:
            require(not digest and not size, "RECORD must not hash itself")
            continue
        body = archive.read(name)
        expected = urlsafe_b64encode(sha256(body).digest()).decode("ascii").rstrip("=")
        require(size == str(len(body)) and digest == "sha256=" + expected,
                f"incorrect RECORD entry for {name}")
    require(not pending, f"missing RECORD entries for {sorted(pending)}")


def check_paths(archive):
    for name in archive.namelist():
        if name.endswith((".so", ".pyd", ".dylib", ".dll")) or ".dist-info/sboms/" in name:
            data = archive.read(name).lower().replace(b"\\", b"/")
            for marker in (b"/users/", b"/home/", b"/var/tmp/", b"/tmp/", b"/orgs/xtheorem/",
                           b"/private/var/folders/", b"/runner/work/"):
                require(marker not in data, f"local build path in {name}")
            if ".dist-info/sboms/" in name:
                require(b"path+file:///" not in data.replace(b"path+file:///source/", b""),
                        f"unexpected local package reference in {name}")


def check_matrix(wheels):
    platforms = ("win_amd64", r"manylinux_2_\d+_x86_64",
                 r"manylinux_2_\d+_aarch64", r"macosx_\d+_\d+_arm64")
    expected = {(f"cp3{minor}", target) for minor in range(11, 15) for target in platforms}
    for wheel in wheels:
        python, abi, tags = wheel.stem.rsplit("-", 3)[-3:]
        matches = {target for target in platforms
                   if any(re.fullmatch(target, tag) for tag in tags.split("."))}
        require(python == abi and len(matches) == 1, f"unexpected release target: {wheel}")
        key = (python, matches.pop())
        require(key in expected, f"duplicate or unexpected release wheel: {wheel}")
        expected.remove(key)
    require(not expected, f"missing release wheels: {sorted(expected)}")


def verify(folder, checksums=None, release_matrix=False):
    manifest = tomllib.loads((BINDING / "pyproject.toml").read_text(encoding="utf-8"))
    project = manifest["project"]
    require(project["name"] == "sultanset", "unexpected distribution name")
    version = project["version"]
    wheels = sorted(folder.glob("*.whl"))
    if release_matrix:
        check_matrix(wheels)
    sources = list(folder.glob("*.tar.gz"))
    require(wheels and len(sources) == 1, "expected wheels and one sdist")
    require(set(folder.iterdir()) == {*wheels, *sources}, "unexpected item in distribution folder")
    require(all(p.is_file() and not p.is_symlink() for p in [*sources, *wheels]),
            "expected regular distribution files")
    prefix = f"sultanset-{version}"
    require(sources[0].name == prefix + ".tar.gz", "wrong source version")
    with tarfile.open(sources[0]) as source:
        names = source.getnames()
        require(len(names) == len(set(names)), "duplicate sdist member")
        metadata(source.extractfile(f"{prefix}/PKG-INFO").read(), project, BINDING / "README.md",
                 sources[0].name)
        # Maturin moves pyproject.toml to the root of the archive.
        manifest["tool"]["maturin"]["manifest-path"] = "bindings/python/Cargo.toml"
        require(tomllib.load(source.extractfile(f"{prefix}/pyproject.toml")) == manifest,
                "sdist pyproject.toml differs from checkout")
        for name in (*LICENSES, "THIRD-PARTY.txt", "README.md"):
            same(source.extractfile(f"{prefix}/{name}").read(), BINDING / name)
        for name in MODULE:
            same(source.extractfile(f"{prefix}/python/sultanset/{name}").read(),
                 BINDING / "python/sultanset" / name)
        for directory in (BINDING, ROOT / "crates/sultanset"):
            files = [directory / "Cargo.toml", *sorted((directory / "src").rglob("*.rs"))]
            if directory == BINDING:
                files += [directory / "Cargo.lock", *sorted((directory / "tests").glob("test_*.py"))]
            else:
                # The published core excludes its standalone research binary.
                files.remove(directory / "src/main.rs")
            for path in files:
                member = prefix + "/" + path.relative_to(ROOT).as_posix()
                try:
                    file = source.extractfile(member)
                except KeyError as exc:
                    raise ValueError(f"missing {member} in source distribution") from exc
                require(file is not None, f"missing {path}")
                if path.name == "Cargo.toml":
                    expected = tomllib.loads(path.read_text(encoding="utf-8"))
                    if directory == BINDING:
                        expected["package"].setdefault("readme", "README.md")
                    require(tomllib.load(file) == expected, f"sdist manifest mismatch for {member}")
                else:
                    same(file.read(), path)
    for wheel in wheels:
        require(wheel.name.startswith(prefix + "-"), f"unexpected version in {wheel.name}")
        with zipfile.ZipFile(wheel) as archive:
            info = prefix + ".dist-info/"
            check_record(archive, info)
            check_paths(archive)
            metadata(archive.read(info + "METADATA"), project, BINDING / "README.md", wheel.name)
            tags = BytesParser().parsebytes(archive.read(info + "WHEEL")).get_all("Tag", [])
            python, abi, platform = wheel.stem.rsplit("-", 3)[-3:]
            expected_tags = {f"{p}-{a}-{s}" for p in python.split(".")
                             for a in abi.split(".") for s in platform.split(".")}
            require(set(tags) == expected_tags, f"wheel tag mismatch in {wheel.name}")
            for name in MODULE:
                same(archive.read("sultanset/" + name), BINDING / "python/sultanset" / name)
            require(any(n.startswith("sultanset/_native.") and n.endswith((".so", ".pyd"))
                        for n in archive.namelist()), f"missing native library in {wheel.name}")
            for name in LICENSES:
                same(archive.read(info + "licenses/" + name), ROOT / name)
            same(archive.read(info + "licenses/THIRD-PARTY.txt"), BINDING / "THIRD-PARTY.txt")
    lines = [f"{sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in [*sources, *wheels]]
    if checksums is not None:
        require(checksums.resolve().parent != folder.resolve(), "write checksums outside the upload folder")
        with checksums.open("x", encoding="ascii", newline="\n") as output:
            output.writelines(lines)
    print("".join(lines), end="")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--checksums", type=Path, help="create an LF-only sha256sum manifest")
    parser.add_argument("--release-matrix", action="store_true", help="require all 16 release wheels")
    args = parser.parse_args()
    verify(args.folder, args.checksums, args.release_matrix)
