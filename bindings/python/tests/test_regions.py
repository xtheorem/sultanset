"""Independent integer oracle for the optional regional selector."""
import bisect
import math
import random
import tempfile
import unittest
from pathlib import Path

from sultanset import ImportRefused, Set


def pack(keys, width):
    return b"".join(k.to_bytes((width + 7) // 8, "big") for k in keys)


class RegionalTests(unittest.TestCase):
    def test_regional_cost_against_all_prunings(self):
        # Enumerate the Cartesian product of left/right plans. Keep every
        # pruning, even when the parent already beats its children.
        width = 1024
        unit = width // 8

        def price(keys):
            _, offers = Set.from_sorted_bytes_explained(
                pack(keys, width), width=width, layout="regional")
            return offers["regional"][0]

        base = price([0])  # full first key plus target-dependent descriptor

        def costs(group, depth):
            if len(group) == 1:
                return [base]
            spread = group[0] ^ group[-1]
            tail = (spread.bit_length() + 7) // 8
            leaf = [(len(group) - 1) * tail]
            if tail <= 8:
                differences = {b - a for a, b in zip(group, group[1:])}
                if len(differences) == 1:
                    leaf.append(0)
                span = (group[-1] - group[0]) // math.gcd(*differences)
                if span < 65536:
                    leaf.append(span // 8 + 1)
            choices = [base + min(leaf)]
            if depth:
                cut = 1 << (spread.bit_length() - 1)
                left = costs([k for k in group if not k & cut], depth - 1)
                right = costs([k for k in group if k & cut], depth - 1)
                choices.extend(a + b for a in left for b in right)
            return choices

        rng = random.Random(187)
        self.assertGreater(base, unit)
        for _ in range(100):
            keys = sorted({(rng.randrange(4) << 1022) + rng.randrange(1 << 17)
                           for _ in range(12)})
            self.assertEqual(price(keys), min(costs(keys, 6)))
        # Unbalanced prefix trees reach the depth cutoff.
        keys = sorted([0] + [1 << j for j in range(0, 1024, 64)])
        self.assertEqual(price(keys), min(costs(keys, 6)))

    def test_hidden_groups(self):
        groups = [(3 << 1000, 3), (17 << 1000, 9), (100 << 1000, 13)]
        keys = [prefix + i * step for prefix, step in groups for i in range(4096)]
        raw = pack(keys, 1024)
        stock, offers = Set.from_sorted_bytes_explained(raw, width=1024, search="regions")
        self.assertEqual(stock.layout, "regional")
        self.assertEqual(offers["regional"], (stock.retained_bytes, "Selected"))
        self.assertLessEqual(stock.retained_bytes, 3 * 160)
        self.assertEqual(stock.to_sorted_bytes(limit=len(keys)), raw)
        self.assertEqual(stock.members(keys[4091], keys[4100], limit=9), keys[4091:4100])
        self.assertEqual(list(stock), keys)
        self.assertEqual(stock.intersection_count(Set.odd_parity(width=1024)),
                         sum(k.bit_count() % 2 for k in keys))
        self.assertEqual(list(stock & Set(keys[::17], width=1024)), keys[::17])
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "regions.ssnp"
            stock.save(path)
            self.assertEqual(list(Set.load(path)), keys)
        with self.assertRaises(ImportRefused):
            Set.from_sorted_bytes(raw, width=1024, layout="regional", max_bytes=len(raw))
        for search in ("packed", "span", "masks", "exceptions", None):
            other, offers = Set.from_sorted_bytes_explained(raw, width=1024, search=search)
            self.assertNotIn("regional", offers)
            self.assertEqual(other, stock)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(raw, width=1024, search="unknown")

    def test_stride_with_holes(self):
        for step in (3, 2**32 + 1, (2**64 - 1) // 1000):
            end = 2**1024 - 1
            keys = [end - i*step for i in range(1000, -1, -1) if i % 11 != 1]
            stock = Set.from_sorted_bytes(pack(keys, 1024), width=1024, search="regions")
            self.assertEqual(stock.layout, "regional")
            self.assertLessEqual(stock.retained_bytes, 286)
            self.assertEqual(list(stock), keys)
            for i in range(1001):
                for k in (end - i*step, end - i*step - 1):
                    self.assertEqual(stock.count_below(k), bisect.bisect_left(keys, k))
                    self.assertEqual(k in stock, k in keys)

    def test_independent_domains(self):
        rng = random.Random(0x18cafe)
        for width in (1, 7, 8, 13, 16, 23, 32, 63, 64, 65, 127, 256, 1023, 1024):
            length = (1 << width) - 1
            base = max(0, length - 65536)
            values = {rng.randrange(length) for _ in range(200)}
            values.update(base + rng.randrange(length - base) for _ in range(5000))
            values.update((0, length - 1))
            keys = sorted(values)
            raw = pack(keys, width)
            stock = Set.from_sorted_bytes(raw, width=width, length=length, layout="regional")
            self.assertEqual(stock.to_sorted_bytes(limit=len(keys)), raw)
            self.assertEqual(stock.count_below(length), len(keys))
            self.assertIsNone(stock.select(len(keys)))
            with self.assertRaises(ValueError):
                _ = length in stock
            probes = keys[::13] + [rng.randrange(length) for _ in range(100)]
            probes += [rng.randrange(base, length) for _ in range(100)]
            for k in probes:
                rank = bisect.bisect_left(keys, k)
                self.assertEqual(stock.count_below(k), rank)
                self.assertEqual(k in stock, k in values)
                self.assertEqual(stock.select(rank), keys[rank])
            self.assertEqual(stock.contains_integers(probes), [k in values for k in probes])
