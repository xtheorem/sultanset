# /// script
# requires-python = ">=3.13,<3.14"
# dependencies = ["psutil==7.2.2"]
# ///
"""Windows paired trials. Run with uv run run.py OUTPUT.csv [--replay PILOT.csv]."""
import argparse
import csv
import hashlib
import json
import random
import secrets
import struct
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

import psutil

ROOT = Path(__file__).resolve().parent
N = 16384
METHODS = ["vec", "btree", "croaring", "roaring", "fold", "packed", "batch"]
CASES = [
    ("uniform", "shuffle", 16), ("uniform", "shuffle", 1024),
    ("tail", "ascending", 4096), ("tail", "descending", 4096),
    ("tail", "shuffle", 4096), ("stride", "shuffle", 1024),
    ("dirty", "shuffle", 1024),
    *(("odd", "shuffle", k) for k in (0, 16, 1024, 8192)),
]
HEADER = ("seed family order edits_each slot method trace_sha256 status input_rss live_rss "
          "peak_rss overlap encoded_bytes build_ns insert_ns remove_ns count_ns first_ns "
          + " ".join(f"repeat{i}_ns" for i in range(1, 10))
          + " hit50_ns hit95_ns hits_ns miss50_ns miss95_ns misses_ns ordered_ns "
          "union_ns union_out_ns intersection_ns intersection_out_ns difference_ns "
          "difference_out_ns xor_ns xor_out_ns timer_ns generic_out_ns normal_ns "
          "checked_ns filter_ns").split()


def trace(seed, family, order, edits):
    # Independent, reproducible streams. Dirty and stride share all high bits.
    group = "stride" if family == "dirty" else family
    rng = random.Random(f"{seed}/{group}")
    if family == "odd":
        a = list(range(1, 2*N, 2))
        rest = list(range(0, 2*N, 2))
        rng.shuffle(a)
        rng.shuffle(rest)
    else:
        if group == "stride":
            values = [x << 40 for x in rng.sample(range(1 << 24), 2*N)]
            if family == "dirty":
                noise = random.Random(f"{seed}/noise")
                for i in range(0, len(values), 64):
                    values[i] |= noise.randrange(1, 1 << 40)
        else:
            values = list(dict.fromkeys(rng.getrandbits(64) for _ in range(2*N)))
            while len(values) < 2*N:
                x = rng.getrandbits(64)
                if x not in values:
                    values.append(x)
        if family == "tail":
            values.sort()
        a, rest = values[:N], values[N:]
    adds = rest[:edits]
    removes = a[N-edits:]
    if family == "tail":
        rng.shuffle(a)
    # Order varies only within the two edit phases.
    for batch in [adds, removes]:
        if order == "shuffle":
            random.Random(f"{seed}/order/{batch is adds}").shuffle(batch)
        else:
            batch.sort(reverse=order == "descending")
    # Reuse the same permutation of indices even when the low bits differ.
    removed = set(removes)
    present = [x for x in a if x not in removed]
    present.extend(rest[:edits])
    absent = rest[edits:] + sorted(removes)
    rng.shuffle(present)
    rng.shuffle(absent)
    b = present[:N//2] + absent[:N//2]
    rng.shuffle(b)
    left = (set(a) | set(adds)) - set(removes)
    right = set(b)
    assert len(left) == len(right) == N and len(left & right) == N//2
    assert set(present) == left and not left.intersection(absent)
    inputs = [a, b, adds, removes, present[:1024], absent[:1024]]
    answers = [left, left | right, left & right, left - right, left ^ right, right]
    return b"".join(struct.pack(f"<{len(xs)+1}Q", len(xs), *xs)
                    for xs in inputs + [sorted(s) for s in answers])


def run(exe, method, family, path):
    # Sample at explicit barriers, with a watchdog for a stalled worker.
    with subprocess.Popen([exe, method, family, path], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True) as child:
        proc = psutil.Process(child.pid)
        watchdog = threading.Timer(30, child.kill)
        watchdog.start()
        try:
            samples = []
            for stage in ["input", "live", "done"]:
                if child.stdout.readline().strip() != stage:
                    raise RuntimeError("worker failed or timed out at " + stage)
                info = proc.memory_info()
                if info.peak_wset > 512 * 2**20:
                    raise MemoryError("peak working set above 512 MiB")
                samples.append(info.peak_wset if stage == "done" else info.rss)
                print(file=child.stdin, flush=True)
            result = child.stdout.readline().strip().split(",")
            if child.wait() or len(result) + len(samples) != len(HEADER)-8:
                raise RuntimeError("worker or oracle failure")
            return samples + result
        finally:
            watchdog.cancel()
            if child.poll() is None:
                child.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--replay", type=Path)
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--competitor-batches", action="store_true",
                        help="include union/difference edit batches for all ordered controls")
    args = parser.parse_args()
    if sys.platform != "win32" or not __debug__ or args.rounds < 1:
        parser.error("use Windows, positive rounds, Python assertions enabled")
    subprocess.run(["cargo", "build", "--locked", "--release"], cwd=ROOT, check=True)
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"], cwd=ROOT))
    exe = Path(meta["target_directory"], "release", "edits64.exe")
    if args.replay:
        with args.replay.open(newline="") as f:
            saved = list(csv.DictReader(f))
        seeds = list(dict.fromkeys(int(r["seed"]) for r in saved))
    else:
        seeds = [secrets.randbits(128) for _ in range(args.rounds)]
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x", newline="") as f, tempfile.TemporaryDirectory() as tmp:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(HEADER)
        path = Path(tmp, "trace.bin")
        row = 0
        for seed in seeds:
            print(f"seed {seed}", flush=True)
            for family, order, edits in CASES:
                data = trace(seed, family, order, edits)
                path.write_bytes(data)
                digest = hashlib.sha256(data).hexdigest()
                methods = METHODS + (["rule", "dense"] if family == "odd" else [])
                if args.competitor_batches:
                    methods += [m + "-batch" for m in METHODS[:5]]
                random.Random(f"{seed}/{family}/{order}/{edits}/methods").shuffle(methods)
                for slot, method in enumerate(methods):
                    prefix = [seed, family, order, edits, slot, method, digest]
                    if args.replay:
                        assert [saved[row][k] for k in HEADER[:7]] == list(map(str, prefix))
                    try:
                        metrics = run(exe, method, family, path)
                        if args.replay:
                            assert [saved[row][k] for k in HEADER[11:13]] == list(map(str, metrics[3:5]))
                    except Exception as exc:
                        writer.writerow(prefix + [str(exc) or "failed"])
                        raise
                    writer.writerow(prefix + ["ok"] + metrics)
                    f.flush()
                    row += 1
        if args.replay:
            assert row == len(saved)
        print(f"{row} checked trials")


if __name__ == "__main__":
    main()
