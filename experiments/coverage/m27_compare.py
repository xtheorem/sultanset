"""Pair medians from two m27_bench runs: python m27_compare.py BEFORE.csv AFTER.csv"""
import csv
import sys

before, after = (
    {(r["workload"], r["step"]): r for r in csv.DictReader(open(path))}
    for path in sys.argv[1:3]
)
print("workload,step,before_ms,after_ms,ratio,before_min,after_min,before_bytes,after_bytes")
for key in (k for k in before if k in after):
    b, a = before[key], after[key]
    ratio = float(b["median_ms"]) / max(float(a["median_ms"]), 1e-4)
    print(*key, b["median_ms"], a["median_ms"], f"{ratio:.2f}", b["min_ms"], a["min_ms"],
          b["peak_extra_bytes"], a["peak_extra_bytes"], sep=",")
