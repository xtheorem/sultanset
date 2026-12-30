"""Exchange snapshots with crates/sultanset/examples/snapshot_exchange.rs.

`write DIR` creates DIR and saves every case. `read DIR` checks a directory
written by either program on any platform. The expected members come from
integer arithmetic here, not from the files or from the library.
Keep the case names, members and rules in step with the Rust program.
"""
import argparse
from pathlib import Path
import sys
import tempfile

from sultanset import MutableSet, Set

HALF = 1 << 1023
LAST = (1 << 1024) - 1
CLIPPED = HALF + 2


def check(ok, message):
    if not ok:
        raise ValueError(message)


def odd(k):
    return k.bit_count() % 2 == 1


def top(k):
    return k >= HALF


def equal(k):
    return k >> 512 == k & ((1 << 512) - 1)


class Listed:
    def __init__(self, keys, *, width, length=None, built=None):
        self.width, self.length = width, 1 << width if length is None else length
        self.keys = frozenset(keys)
        self.near = self.keys
        self.count = len(self.keys)
        # An arbitrary order also exercises sorting before the write.
        self.built = built or Set(reversed(sorted(self.keys)), width=width, length=length)

    def contains(self, k):
        return k in self.keys


class Ruled:
    """A predicate, its exact count before edits, and the keys that differ."""

    def __init__(self, base, rule, count, flips=()):
        self.width, self.length = base.width, base.length
        self.rule, self.near = rule, frozenset(flips)
        removed = {k for k in self.near if rule(k)}
        added = self.near - removed
        self.count = count + len(added) - len(removed)
        self.built = base
        if self.near:
            def keys(values):
                return Set(values, width=self.width, length=self.length)
            self.built = (base | keys(added)) - keys(removed)

    def contains(self, k):
        return self.rule(k) != (k in self.near)


def cases():
    out = {}
    # Both ends and the high bit, around byte and machine word boundaries.
    for w in (1, 7, 8, 9, 63, 64, 65, 127, 128, 129, 1023, 1024):
        high, end = 1 << (w - 1), (1 << w) - 1
        out[f"edges-{w:04}"] = Listed([0, 1, high - 1, high, end - 1, end], width=w)
    bits = [k for i in range(1024) for k in ((1 << i) - 1, 1 << i, LAST - (1 << i))]
    out["every-bit-1024"] = Listed(bits, width=1024)
    out["stock-1024"] = Listed((k for k in range(4096) if k % 7 != 3), width=1024, length=4097)
    out["clipped-1024"] = Listed([0, 1 << 64, HALF, HALF + 1], width=1024, length=CLIPPED)
    out["empty-0065"] = Listed([], width=65)
    out["empty-domain-0064"] = Listed([], width=64, length=0)

    # Insert a high cluster, then delete part of it and add both ends.
    base = 1 << 960
    live = MutableSet(range(base, base + 3000), width=1024)
    live.difference_update(range(base, base + 3000, 3))
    live.add(0)
    live.add(LAST)
    keys = {base + i for i in range(3000) if i % 3} | {0, LAST}
    out["edited-list-1024"] = Listed(keys, width=1024, built=live.freeze())

    parity = Set.odd_parity(width=1024)
    high = Set.bit(0, width=1024)
    halves = Set.equal_halves(width=1024)
    edges = [0, 1, 1 << 64, HALF, HALF + 1, LAST]
    out["parity-1024"] = Ruled(parity, odd, HALF, edges)
    out["even-parity-1024"] = Ruled(~parity, lambda k: not odd(k), HALF, edges)
    out["high-bit-1024"] = Ruled(high, top, HALF, [0, HALF - 1, HALF, LAST])
    out["low-bit-0129"] = Ruled(Set.bit(128, width=129), lambda k: k & 1 == 1, 1 << 128,
                                [0, 1, 1 << 128, (1 << 128) + 1])
    out["halves-1024"] = Ruled(halves, equal, 1 << 512, [0, 1, HALF, HALF + (1 << 511), LAST])
    out["full-clipped-1024"] = Ruled(Set.full(width=1024, length=CLIPPED), lambda k: True, CLIPPED,
                                     [0, 1 << 64, HALF + 1])
    out["parity-clipped-1024"] = Ruled(Set.odd_parity(width=1024, length=CLIPPED), odd,
                                       (1 << 1022) + 1, [0, HALF, HALF + 1])
    # The complement of an explicit list. No rule is stored.
    out["list-complement-1024"] = Ruled(~Set(width=1024), lambda k: True, 1 << 1024, edges)
    # Stored graphs, first in natural and then in paired bit order.
    out["parity-and-high-1024"] = Ruled(parity & high, lambda k: odd(k) and top(k), 1 << 1022,
                                        [0, HALF, LAST])
    out["halves-minus-high-1024"] = Ruled(halves - high, lambda k: equal(k) and not top(k), 1 << 511,
                                          [0, 1, HALF, LAST])
    # Undone edits must leave nothing behind in the file.
    flips = Set([0, 1, 1 << 63, (1 << 64) - 1], width=64)
    out["undone-edits-0064"] = Ruled(Set.odd_parity(width=64) ^ flips ^ flips, odd, 1 << 63)
    return out


def probes(case):
    """Zero, the end of the domain, both sides of every bit, and nearby edits."""
    last = (1 << case.width) - 1
    keys = {k for i in range(case.width)
            for k in ((1 << i) - 1, 1 << i, (1 << i) + 1, last - (1 << i))}
    keys.update(k + step for k in (*case.near, case.length) for step in (-1, 0, 1))
    return sorted(k for k in keys if 0 <= k < case.length)


def verify(path, case, scratch):
    restored = Set.load(path)
    check((restored.width, restored.length) == (case.width, case.length), "wrong width or length")
    check(restored.cardinality() == case.count, "wrong cardinality")
    keys = probes(case)
    expected = [case.contains(k) for k in keys]
    check(restored.contains_integers(keys) == expected, "wrong membership")
    if isinstance(case, Listed):
        check(list(restored) == sorted(case.keys), "wrong members")
        with Set.open(path) as view:
            check((view.width, view.length, view.cardinality())
                  == (case.width, case.length, case.count), "wrong inventory view")
            check(view.contains_integers(keys) == expected, "wrong inventory view")
    else:
        try:
            Set.open(path).close()
        except ValueError:
            pass
        else:
            raise ValueError("a rule opened as a finite inventory")
        # Compare complete windows at both ends and across wide bit boundaries.
        starts = {0, case.length - 16, *((1 << bit) - 8 for bit in (8, 64, 128, 512, 1023))}
        for start in starts:
            if start + 16 <= case.length:
                window = [k for k in range(start, start + 16) if case.contains(k)]
                check(restored.members(start, start + 16, limit=16) == window,
                      "wrong members in a window")
    # Independent construction and restoration must both yield these bytes.
    for source, message in ((case.built, "bytes differ from a local writer"),
                            (restored, "bytes change after restoration")):
        copy = scratch / "copy.ssnp"
        source.save(copy)
        same = copy.read_bytes() == path.read_bytes()
        copy.unlink()
        check(same, message)


def write(folder):
    # Refuse an existing directory so that no stale file survives.
    folder.mkdir(parents=True)
    items = cases()
    for name, case in items.items():
        case.built.save(folder / f"{name}.ssnp")
    print(f"Python wrote {len(items)} snapshots")


def read(folder):
    found = {p.name for p in folder.iterdir()}
    items = cases()
    if differ := found ^ {f"{name}.ssnp" for name in items}:
        raise ValueError(f"missing or unexpected files: {sorted(differ)}")
    with tempfile.TemporaryDirectory() as tmp:
        for name, case in items.items():
            path = folder / f"{name}.ssnp"
            try:
                verify(path, case, Path(tmp))
            except (ValueError, OverflowError) as error:
                raise ValueError(f"{path}: {error}") from error
    print(f"Python read {len(items)} snapshots")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=["write", "read"])
    parser.add_argument("folder", type=Path, metavar="DIR")
    args = parser.parse_args()
    try:
        {"write": write, "read": read}[args.action](args.folder)
    except (OSError, ValueError, OverflowError) as error:
        sys.exit(f"Error: {error}")
