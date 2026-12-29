"""Build a wheel from one trusted sdist in a fresh tree, without local path metadata."""
import argparse
import csv
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from base64 import urlsafe_b64encode
from hashlib import sha256

from check_python_dist import check_record, check_paths


def neutral_sbom(data):
    # Cargo component IDs and their references must change together. Preserve
    # each package path, version and target suffix, including in dependencies.
    # Local download URLs do not identify a public distribution.
    data = re.sub(rb'\?download_url=file://[^"#\n]+', b'', data)
    return re.sub(rb'path\+file:///[^"\n]*?/sultanset-[0-9.]+/(?=bindings/python#|crates/sultanset#)',
                  b'path+file:///source/', data)


def prepare(source, output):
    with zipfile.ZipFile(source) as original:
        record, = [p for p in original.namelist() if p.endswith(".dist-info/RECORD")]
        info = record.removesuffix("RECORD")
        check_record(original, info)
        rows = []
        with zipfile.ZipFile(output, "x") as result:
            for entry in original.infolist():
                name = entry.filename
                if entry.is_dir() or name == record:
                    continue
                body = original.read(name)
                if name.startswith(info + "sboms/") and name.endswith(".json"):
                    body = neutral_sbom(body)
                digest = urlsafe_b64encode(sha256(body).digest()).decode().rstrip("=")
                rows.append([name, "sha256=" + digest, len(body)])
                result.writestr(entry, body)
            buf = io.StringIO(newline="")
            csv.writer(buf, lineterminator="\n").writerows([*rows, [record, "", ""]])
            result.writestr(original.getinfo(record), buf.getvalue())
    with zipfile.ZipFile(output) as result:
        check_record(result, info)
        check_paths(result)


def build(folder, interpreter):
    folder = folder.resolve()
    archive, = folder.glob("*.tar.gz")
    if any(k.endswith("RUSTFLAGS") or k in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER")
           for k in os.environ):
        raise SystemExit("Clear inherited Rust flags and wrappers before building")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        with tarfile.open(archive) as source:
            source.extractall(root, filter="data")
        project = root / archive.name.removesuffix(".tar.gz")
        cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
        flags = [f"--remap-path-prefix={base}={replacement}" for base, replacement in
                 [(Path.home(), "/builder"), (cargo, "/cargo"), (root, "/build")]]
        env = dict(os.environ, CARGO_TARGET_DIR=str(root / "target"),
                   CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))
        subprocess.run(["maturin", "build", "--release", "--locked", "--strip",
                        "--compatibility", "pypi", "-i", interpreter, "-o", str(root)],
                       cwd=project, env=env, check=True)
        wheel, = root.glob("*.whl")
        clean = root / "verified.whl"
        prepare(wheel, clean)
        with (folder / wheel.name).open("xb") as dest:
            dest.write(clean.read_bytes())
        print(wheel.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("-i", default=sys.executable, help="target Python interpreter")
    args = parser.parse_args()
    build(args.folder, args.i)
