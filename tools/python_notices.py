"""Collect notices for the locked Python build, including build and target dependencies."""
from collections import defaultdict
import json
from pathlib import Path
import subprocess

BINDING = Path(__file__).resolve().parents[1] / "bindings/python"


def notices():
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--locked", "--format-version", "1"], cwd=BINDING))
    groups = defaultdict(list)
    for pkg in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        if pkg["source"] is None:
            continue
        name = pkg["name"]
        root = Path(pkg["manifest_path"]).parent
        if name == "fxhash" and pkg["version"] == "0.2.1":
            # This archive carries its notice in lib.rs and offers Apache-2.0.
            header = (root / "lib.rs").read_text(encoding="utf-8").split("#!")[0]
            text = header.strip() + "\n\nSee LICENSE-APACHE in this distribution."
        else:
            license_file = "LICENSE" if name in ("biodivine-lib-bdd", "target-lexicon") else "LICENSE-MIT"
            text = (root / license_file).read_text(encoding="utf-8")
            if name == "unicode-ident":
                text += "\n" + (root / "LICENSE-UNICODE").read_text(encoding="utf-8")
        groups[text.strip()].append(f"{name} {pkg['version']}")
    parts = ["Third-party notices for the SultanSet Python build, including build tools and optional targets."]
    for body, packages in groups.items():
        parts.extend([", ".join(packages), body])
    return "\n\n".join(parts) + "\n"


if __name__ == "__main__":
    (BINDING / "THIRD-PARTY.txt").write_text(notices(), encoding="utf-8", newline="\n")
