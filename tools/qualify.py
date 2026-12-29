"""Run the local Rust release matrix in a source checkout. Requires cached toolchains."""
import os
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def run(*command):
    print("+", *command, flush=True)
    subprocess.run(command, cwd=ROOT, check=True)


def main():
    if any(k.endswith("RUSTFLAGS") or k in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER")
           for k in os.environ):
        sys.exit("clear compiler flags and wrappers before qualification")
    os.environ.update(CARGO_NET_OFFLINE="true", RUSTDOCFLAGS="-D warnings -D missing-docs")
    run("rustc", "-Vv")
    for name in ("sultanset", "sultanset-store"):
        path = f"crates/{name}/Cargo.toml"
        manifest = tomllib.loads((ROOT / path).read_text())
        msrv = manifest["package"]["rust-version"]
        args = ["--manifest-path", path]
        locked = ["--locked", *args]
        run("cargo", "fmt", "--check", *args)
        run("cargo", "clippy", *locked, "--all-targets", "--all-features", "--", "-D", "warnings")
        run("cargo", f"+{msrv}.0", "check", *locked, "--all-targets", "--all-features")
        run("cargo", "doc", *locked, "--no-deps", "--lib", "--all-features")
        for feature in manifest["features"]:
            run("cargo", "check", *locked, "--all-targets", "--no-default-features", "--features", feature)
        test = ["cargo", "test", *locked, "--release"]
        run(*test)
        run(*test, "--all-features")
        if name == "sultanset" and sys.platform == "win32":
            run(*test, "--all-features", "--target", "i686-pc-windows-msvc")
    print("Rust qualification passed")


if __name__ == "__main__":
    main()
