"""Input control only. Measure CRC on a stable local snapshot. No set decoding."""
import mmap
from pathlib import Path
import sys
from time import perf_counter
import zlib

path = Path(sys.argv[1])
if path.stat().st_size > 1_280_000_018:
    raise ValueError("input outside the wide test budget")


def check(data):
    with memoryview(data) as frame:
        if frame[:5] != b"SSNP\x02" or zlib.crc32(frame[:-4]) != int.from_bytes(frame[-4:], "big"):
            raise ValueError("expected SSNP v2 with a valid CRC")


for mode in ("read", "map", "map", "read"):
    start = perf_counter()
    with path.open("rb") as source:
        if mode == "read":
            check(source.read())
        else:
            with mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as mapping:
                check(mapping)
    print(mode, round(perf_counter() - start, 4))
