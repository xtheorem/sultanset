"""Measure a packed 1,024-bit inventory and verify the snapshot round trip."""
import argparse
import hashlib
from pathlib import Path
import secrets
from tempfile import TemporaryDirectory

from sultanset import Set


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--draws", type=int, default=4096)
    parser.add_argument("--seed", type=bytes.fromhex, help="32 bytes in hexadecimal")
    args = parser.parse_args()
    if args.draws < 1:
        parser.error("provide a positive draw count")
    seed = secrets.token_bytes(32) if args.seed is None else args.seed
    if len(seed) != 32:
        parser.error("provide exactly 32 seed bytes")
    print(f"seed {seed.hex()} draws {args.draws}", flush=True)
    raw = args.draws * 128
    data = hashlib.shake_256(seed).digest(raw)
    ids = Set.from_bytes(data, width=1024, layout="packed", max_workers=2, max_bytes=2 * raw)
    del data
    n = ids.cardinality()
    limits = dict(max_bytes=2 * raw + 65536, max_key_bytes=raw)
    with TemporaryDirectory() as folder:
        path = Path(folder) / "inventory.ssnp"
        ids.save(path, **limits)
        restored = Set.load(path, **limits)
        if restored.cardinality() != n or restored.intersection_count(ids) != n:
            raise RuntimeError("snapshot differs from the imported set")
        print(f"distinct {n} packed {128 * n} snapshot {path.stat().st_size}")


if __name__ == "__main__":
    main()
