"""Validate input and timings. A ratio above one favors Prepared32."""
import csv
from collections import defaultdict
from math import isfinite
from statistics import median
from pathlib import Path
import sys

ARMS = ('prepared repeat reverse adaptive croaring runs roaring build_prepared '
        'build_croaring build_roaring convert_count build_runs').split()


def read(path):
    cases = defaultdict(dict)
    details = {}
    with open(path, newline='') as f:
        for row in csv.DictReader(f):
            arm = row.pop('arm')
            key = (row['family'], int(row['pair']))
            value = float(row.pop('median_ns'))
            samples = [float(row.pop(f'ns{i}')) for i in range(11)]
            if not all(isfinite(x) and x > 0 for x in samples) or value != median(samples):
                raise ValueError(f'invalid samples for {key} {arm}')
            if details.setdefault(key, row) != row or arm in cases[key]:
                raise ValueError(f'duplicate or inconsistent rows for {key}')
            cases[key][arm] = value
    if not cases or any(set(row) != set(ARMS) for row in cases.values()):
        raise ValueError('missing measurements')
    return cases, details


def summary(path):
    cases, details = read(path)
    for family, start in sorted({(f, i//10*10) for f, i in cases}):
        keys = sorted(k for k in cases if k[0]==family and start <= k[1] < start+10)
        totals = {k: sum(cases[i][k] for i in keys) for k in ARMS}
        def size(k):
            return sum(int(details[i][k]) for i in keys)
        print(f'{family} {start} to {start+9}, summed medians in us')
        print(' '.join(f'{k}={v/1000:.3f}' for k,v in totals.items()))
        print('retained bytes',size('a_bytes')+size('b_bytes'),
              'adaptive',size('adaptive_a')+size('adaptive_b'),
              'CRoaring payload only',size('c_payload'),size('runs_payload'))
        ratios = [cases[i]['croaring']/cases[i]['prepared'] for i in keys]
        print('CRoaring/prepared', ' '.join(f'{r:.2f}' for r in ratios))


def reported():
    """Recompute the published subtotals from the bundled median samples."""
    here = Path(__file__).resolve().parent
    census = {(name, i) for name in ("census-income", "census1881") for i in range(40)}
    challenge = {(name, i) for name in ("unicode", "jitter", "scatter", "punctured")
                 for i in range(10)}
    sparse = {("jitter", i) for i in range(2, 10)}
    for trial, build in (("baseline", "portable"), ("dispatch", "simd")):
        print(build)
        for path, expected in (
            (here / f"{trial}-census.csv", census),
            (here.parent / "qualification" / f"final-{build}.csv", challenge),
        ):
            rows, _ = read(path)
            if {k for k in rows if k[0] != "controls"} != expected:
                raise ValueError(f"unexpected pairs in {path}")

            def compare(label, keys):
                times = [rows[k] for k in sorted(keys)]
                wins = sum(t["prepared"] < t["croaring"] for t in times)
                print(f"{label}: {wins}/{len(keys)} wins", end="")
                if keys == census:
                    extra = sum(t["convert_count"] - t["prepared"] for t in times)
                    saved = sum(t["adaptive"] - t["prepared"] for t in times)
                    print(f", break-even {extra / saved:.2f} rounds" if saved > 0
                          else ", no positive time saving")
                else:
                    a = sum(t["prepared"] for t in times) / 1000
                    b = sum(t["croaring"] for t in times) / 1000
                    print(f", prepared {a:.2f} us, CRoaring {b:.2f} us")

            if expected == census:
                compare("census", census)
            else:
                compare("challenge", challenge)
                compare("without progressions", {k for k in challenge if k[0] != "punctured"})
                compare("sparse jitter", sparse)


if __name__ == "__main__":
    if sys.argv[1:] == ["--reported"]:
        reported()
    elif len(sys.argv) == 2:
        summary(sys.argv[1])
    else:
        raise SystemExit("usage: summary.py CSV | --reported")
