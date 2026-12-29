"""Run with an installed wheel in a clean environment. No downloads."""
import argparse
import csv
from pathlib import Path
from random import Random
from secrets import randbits
from time import perf_counter_ns

from sultanset import Set


def oracle(rng):
    for width in range(1, 1025):
        length = (1 << width) - rng.randrange(1 << min(6, width))
        keys = [0, length - 1, *[rng.randrange(length) for _ in range(24)]]
        a, b = set(keys), set(keys[::3])
        x = Set(keys, width=width, length=length)
        y = Set(reversed(keys[::3]), width=width, length=length)
        ordered = sorted(a)
        assert list(x) == ordered
        assert x.contains_integers(keys) == [True] * len(keys)
        assert x.intersection_count(y) == len(a & b)
        assert (~x).cardinality() == length - len(a)
        assert (x - y).first(len(a)) == sorted(a - b)
        assert x.select(len(a)) is None and x.count_below(length) == len(a)
        for j, key in enumerate(ordered):
            assert x.select(j) == key and x.count_below(key) == j
        raw = x.to_sorted_bytes(limit=len(a))
        assert raw == b"".join(k.to_bytes((width + 7) // 8, "big") for k in ordered)
        assert Set.from_sorted_bytes(raw, width=width, length=length) == x


def trial(width, family, a, b, probes, rng, writer, seed):
    x, y = Set(a, width=width), Set(b, width=width)
    u, v = set(a), set(b)
    hits = [k in u for k in probes]
    expected = len(u & v)
    assert x.contains_integers(probes) == hits and x.intersection_count(y) == expected
    assert list(x) == sorted(u)
    tasks = {
        "build": (lambda: Set(a, width=width), lambda: set(a)),
        "probes": (lambda: x.contains_integers(probes), lambda: [k in u for k in probes]),
        "count": (lambda: x.intersection_count(y), lambda: len(u & v)),
        "ordered": (lambda: list(x), lambda: sorted(u)),
    }
    for turn in range(11):
        order = [(task, arm) for task in tasks for arm in range(2)]
        rng.shuffle(order)
        for task, arm in order:
            call = tasks[task][arm]
            start = perf_counter_ns()
            for _ in range(10):
                call()
            ns = perf_counter_ns() - start
            writer.writerow([seed, family, width, len(u), len(v), expected, len(probes),
                             x.layout, task, ("sultanset", "set")[arm], turn, ns])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("output", type=Path)
    ap.add_argument("--seed", type=int)
    args = ap.parse_args()
    if not __debug__:
        ap.error("enable assertions")
    seed = randbits(64) if args.seed is None else args.seed
    print("seed", seed, flush=True)
    rng = Random(seed)
    oracle(rng)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x", newline="") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow("seed family width n m common probes layout task arm turn ns_per_ten".split())
        for width, family in [(32, "uniform"), (1024, "prefix"), (1024, "scattered")]:
            base = rng.getrandbits(1008) << 16 if family == "prefix" else 0
            bits = 16 if family == "prefix" else width
            keys = set()
            while len(keys) < 24576:
                keys.add(base | rng.getrandbits(bits))
            keys = sorted(keys)
            rng.shuffle(keys)
            trial(width, family, keys[:16384], keys[8192:], keys[14336:18432],
                  rng, writer, seed)


if __name__ == "__main__":
    main()
