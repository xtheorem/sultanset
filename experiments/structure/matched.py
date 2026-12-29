"""Matched bit frequencies, different best layouts. Requires SultanSet 0.2.0.

Run with Python 3.13 and the installed candidate wheel. No RNG, no time
measurements. Costs below are the documented x64 logical buffer lengths.
The restricted search is an experiment, independent of library selection.
"""
from collections import Counter, defaultdict
from itertools import accumulate
from sultanset import Set

FLAGS = tuple(range(0, 960, 80))
BASE = [sum(((i >> j) & 1) << col for j, col in enumerate(FLAGS))
        for i in range(4096)]
RARE = tuple(range(1, 7))
ROWS = 24


def partitions(prefix=(0,)):
    if len(prefix) == len(RARE):
        yield prefix
        return
    for group in range(max(prefix) + 2):
        yield from partitions((*prefix, group))


def price(t, e):
    # All rare positions share an already active word.
    table = 512 << t
    codes = (4096 - e) * ((12 + t + 7) // 8)
    return 128 + 12 * 64 + 128 * e + min(table, codes)


def check(groups):
    keys = [x | sum(1 << bit for bit, group in zip(RARE, groups)
                    if i // ROWS == group) for i, x in enumerate(BASE)]
    cells = defaultdict(int)
    for i, x in enumerate(keys):
        while x:
            low = x & -x
            cells[low.bit_length() - 1] |= 1 << i
            x -= low
    counts = {col: rows.bit_count() for col, rows in cells.items()}
    assert counts == dict.fromkeys(FLAGS, 2048) | dict.fromkeys(RARE, ROWS)
    assert len(set(keys)) == 4096
    ids = Set(keys, width=1024)
    assert list(ids) == sorted(keys)
    assert ids.intersection_count(Set.odd_parity(width=1024)) == 2048
    assert sum(x.bit_count() % 2 for x in keys) == 2048

    # All 64 masks, counting distinct exceptional rows from the actual keys.
    offers = []
    for subset in range(64):
        fixed = sum(1 << bit for j, bit in enumerate(RARE) if not subset >> j & 1)
        e = sum(bool(x & fixed) for x in keys)
        offers.append((price(subset.bit_count(), e), subset, e))
    best, mask, exceptions = min(offers)
    # Verify a complete reconstruction from occupancy codes and exceptions.
    positions = sorted((*FLAGS, *(bit for j, bit in enumerate(RARE) if mask >> j & 1)))
    allowed = sum(1 << bit for bit in positions)
    outside = {x for x in keys if x & ~allowed}
    codes = {sum(((x >> col) & 1) << j for j, col in enumerate(positions))
             for x in keys if x not in outside}
    restored = {sum(((code >> j) & 1) << col for j, col in enumerate(positions))
                for code in codes}
    assert len(outside) == exceptions and restored | outside == set(keys)

    # Detect equal and disjoint supports from the data. Compare only prefixes.
    supports = Counter(cells[bit] for bit, count in counts.items() if count == ROWS)
    occupied = 0
    for rows in supports:
        assert not occupied & rows
        occupied |= rows
    widths = accumulate(sorted(supports.values()), initial=0)
    costs = [price(t, (len(supports) - j) * ROWS) for j, t in enumerate(widths)]
    assert best == min(costs)
    return ids.layout, ids.retained_bytes, best, mask.bit_count(), exceptions, len(costs)


def pair_trial():
    # Flip one of three rare switches on the same 24 tests. Six copies
    # of each even triple become six copies of each odd triple.
    matrices = []
    for flip in (0, 1):
        keys = []
        supports = [0] * 1024
        for i, base in enumerate(BASE):
            label = min(i, 4095 - i)
            triple = ((0, 3, 5, 6)[label // 3] ^ flip) if label < 12 else 0
            x = base | (triple << 1)
            keys.append(x)
            while x:
                low = x & -x
                supports[low.bit_length() - 1] |= 1 << i
                x -= low
        matrices.append([(a & b).bit_count() for j, a in enumerate(supports)
                         for b in supports[j:]])
        ids = Set(keys, width=1024)
        assert list(ids) == sorted(keys)
        assert ids.intersection_count(Set.odd_parity(width=1024)) == 2048
        assert sum(x.bit_count() % 2 for x in keys) == 2048
        costs = {}
        for free in range(8):
            t = free.bit_count()
            fixed = (7 ^ free) << 1
            e = sum(bool(x & fixed) for x in keys)
            assert costs.setdefault(t, price(t, e)) == price(t, e)
        hits = sum((x & 14) == 14 for x in keys)
        print("pair", flip, ids.layout, ids.retained_bytes, costs, hits)
        expected = (3712, 4224)[flip]
        assert hits == 6 * flip and 14 not in keys
        assert min(costs.values()) == expected and costs[flip] == expected
        assert ids.retained_bytes == expected, "review the 0.2.0 x64 buffer baseline"
    assert matrices[0] == matrices[1]
    print("equal counts incl diagonal", len(matrices[0]))


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O to check the results")
    pair_trial()
    cases = {''.join(map(str, p)): check(p) for p in partitions()}
    assert len(cases) == 203
    print("groups layout retained optimum free_rare exceptions prefix_prices")
    for name in ["000000", "012345", "000012", "000123", "001122"]:
        print(name, *cases[name])
    print("by cost pair", sorted(Counter((v[1], v[2]) for v in cases.values()).items()))
    matches = sum(v[1] == v[2] for v in cases.values())
    print("minimum attained", matches, "of", len(cases))
    assert matches == 203, "review the 0.2.0 selector against the restricted family"
    print("largest difference", max(v[1] - v[2] for v in cases.values()))
    print("prefix prices", sum(v[5] for v in cases.values()), "vs", len(cases) * 64)
