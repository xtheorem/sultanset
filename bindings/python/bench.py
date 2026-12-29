"""Time integer input, integer lookups and subset tests for one or two builds.

Each build is a directory holding an importable ``sultanset`` package. Nothing
is installed. Two builds are compared in fresh processes, each run twice per
round in rotated order, so the same build measured against itself gives the
noise that a real difference must exceed.

    python -B -s -E bench.py compare old=DIR new=DIR [--rounds 5] [--csv FILE]
    python -B -s -E bench.py worker DIR

Universe and membership: every set is an explicit list of integers in
[0, 2**width). Build times cover iteration of an existing Python list (or a
generator where named), conversion, sorting, duplicate removal and layout
choice. Lookup times cover conversion of each query and the list of answers.
Subset times cover one comparison of two resident sets. Creating the Python
integers and the operands is excluded.
"""
import argparse
import csv as csv_file
import random
import secrets
import statistics
import subprocess
import sys
from pathlib import Path
from timeit import repeat


def fixtures(seed):
    rng = random.Random(seed)
    n = 200_000
    ascending = list(range(0, 2 * n, 2))
    scattered32 = rng.sample(range(1 << 32), n)
    scattered64 = [rng.getrandbits(64) for _ in range(n)]
    small = list(range(n // 2))
    rng.shuffle(small)
    big128 = [rng.getrandbits(128) for _ in range(n)]
    mixed128 = [v if i % 2 else v >> 80 for i, v in enumerate(big128)]
    queries = [rng.randrange(2 * n) for _ in range(n)]
    return n, ascending, scattered32, scattered64, small, big128, mixed128, queries


def arms(Set, seed):
    n, ascending, scattered32, scattered64, small, big128, mixed128, queries = fixtures(seed)
    stock32 = Set(ascending, width=32)
    stock1024 = Set(ascending, width=1024)
    half = Set(ascending[::2], width=32)
    other = Set([v + 1 for v in ascending], width=32)
    expected = [q % 2 == 0 for q in queries]
    wide_queries = [q << 900 for q in queries]
    wide_expected = [q == 0 for q in queries]

    def encode(values, stride):
        return b"".join(v.to_bytes(stride, "big") for v in values)

    # name, callable, units per call, check on the result
    yield "build 32-bit ascending", lambda: Set(ascending, width=32), n, lambda s: len(s) == n
    yield "build 32-bit scattered", lambda: Set(scattered32, width=32), n, lambda s: len(s) == n
    yield "build 64-bit scattered", lambda: Set(scattered64, width=64), n, lambda s: len(s) == len(set(scattered64))
    yield "build 32-bit generator", lambda: Set((v for v in ascending), width=32), n, lambda s: len(s) == n
    yield "build 1024-bit small keys", lambda: Set(small, width=1024), len(small), lambda s: len(s) == len(small)
    yield "build 128-bit wide keys", lambda: Set(big128, width=128), n, lambda s: len(s) == len(set(big128))
    yield "build 128-bit alternating", lambda: Set(mixed128, width=128), n, lambda s: len(s) == len(set(mixed128))
    yield "build three keys", lambda: Set([7, 2, 7], width=64, length=10), 1, lambda s: len(s) == 2
    yield "lookup 32-bit, in loop", lambda: [q in stock32 for q in queries], n, lambda r: r == expected
    yield "lookup 1024-bit small, in loop", lambda: [q in stock1024 for q in queries], n, lambda r: r == expected
    yield "lookup 1024-bit wide, in loop", lambda: [q in stock1024 for q in wide_queries], n, lambda r: r == wide_expected
    yield "lookup 32-bit, encode + contains_many", lambda: stock32.contains_many(encode(queries, 4)), n, lambda r: r == expected
    yield "lookup 1024-bit, encode + contains_many", lambda: stock1024.contains_many(encode(queries, 128)), n, lambda r: r == expected
    if hasattr(Set, "contains_integers"):
        yield "lookup 32-bit, contains_integers", lambda: stock32.contains_integers(queries), n, lambda r: r == expected
        yield "lookup 1024-bit, contains_integers", lambda: stock1024.contains_integers(queries), n, lambda r: r == expected
    yield "subset, larger in smaller", lambda: stock32 <= half, 1, lambda r: r is False
    yield "strict subset, equal sizes", lambda: stock32 < other, 1, lambda r: r is False
    yield "subset, smaller in larger", lambda: half <= stock32, 1, lambda r: r is True
    yield "subset, same object", lambda: stock32 <= stock32, 1, lambda r: r is True


def worker(path, seed):
    sys.path.insert(0, path)
    import sultanset
    from sultanset import Set

    if not Path(sultanset.__file__).resolve().is_relative_to(Path(path).resolve()):
        raise ValueError(f"loaded a different installation than {path}")
    for name, call, units, check in arms(Set, seed):
        assert check(call()), name
        once = min(repeat(call, number=1, repeat=2))
        number = max(1, min(1000, int(0.05 / max(once, 1e-9))))
        best = statistics.median(repeat(call, number=number, repeat=7)) / number
        print(f"{name}\t{units}\t{best * 1e9 / units:.2f}", flush=True)


def compare(builds, rounds, csv, seed):
    print(f"seed={seed}", flush=True)
    labels = [(name, copy) for name in builds for copy in "ab"]
    seen = {}
    rows = []
    for turn in range(rounds):
        order = labels[turn % len(labels):] + labels[:turn % len(labels)]
        for name, copy in order:
            out = subprocess.run(
                [sys.executable, "-B", "-s", "-E", __file__, "worker", builds[name], "--seed", str(seed)],
                check=True, capture_output=True, text=True,
            ).stdout
            for line in out.splitlines():
                arm, units, ns = line.split("\t")
                seen.setdefault(arm, {}).setdefault((name, copy), []).append(float(ns))
                rows.append((turn, name, copy, arm, units, ns, seed))
    if csv:
        Path(csv).parent.mkdir(parents=True, exist_ok=True)
        with open(csv, "x", encoding="utf-8", newline="") as f:
            writer = csv_file.writer(f, lineterminator="\n")
            writer.writerow(["round", "build", "copy", "arm", "units", "ns_per_unit", "seed"])
            writer.writerows(rows)
    first, *rest = builds
    print(f"ns per key (per call for subset and three keys), median of {rounds} rounds")
    print("same-build ratio is copy a over copy b: the noise a difference must exceed")
    head = f"{'arm':42}" + "".join(f"{b:>12}" for b in builds)
    print(head + "".join(f"{first + '/' + b:>12}" for b in rest) + f"{'same-build':>16}")
    for arm, by in seen.items():
        mid = {}
        noise = []
        for b in builds:
            a, c = by.get((b, "a")), by.get((b, "b"))
            if a:
                mid[b] = statistics.median(a + c)
                noise.append(statistics.median(a) / statistics.median(c))
        line = f"{arm:42}" + "".join(f"{mid[b]:12.1f}" if b in mid else f"{'':12}" for b in builds)
        for b in rest:
            line += f"{mid[first] / mid[b]:12.2f}" if first in mid and b in mid else f"{'':12}"
        print(line + f"{'  ' + ' '.join(f'{x:.2f}' for x in noise):>16}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="mode", required=True)
    one = sub.add_parser("worker")
    one.add_argument("path")
    two = sub.add_parser("compare")
    two.add_argument("builds", nargs="+", metavar="NAME=DIR")
    two.add_argument("--rounds", type=int, default=5)
    two.add_argument("--csv")
    for command in (one, two):
        command.add_argument("--seed", type=int, help="reuse a prior seed")
    args = parser.parse_args()
    if not __debug__:
        parser.error("enable assertions for correctness checks")
    seed = args.seed if args.seed is not None else secrets.randbits(64)
    if args.mode == "worker":
        print(f"seed={seed}", file=sys.stderr)
        worker(args.path, seed)
    else:
        builds = dict(b.split("=", 1) for b in args.builds)
        if len(builds) != len(args.builds) or args.rounds < 1 or (args.csv and Path(args.csv).exists()):
            parser.error("use distinct labels, positive rounds and a fresh CSV path")
        compare(builds, args.rounds, args.csv, seed)


if __name__ == "__main__":
    main()
