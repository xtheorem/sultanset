"""Ordinary imports, storage reports and symbolic queries against Python integers."""
import unittest

from sultanset import ImportRefused, Set


class EverydayAPI(unittest.TestCase):
    def test_ordinary_import_policy(self):
        for width in (10, 64, 256, 1024):
            values = [17, 510, 1, 17, 0, 8]
            n = (width + 7) // 8
            raw = b"".join(x.to_bytes(n, "big") for x in values)
            opts = dict(width=width, length=511, search="regions", max_workers=1)
            stock = Set(iter(values), **opts)
            for s in [stock, Set.from_bytes(raw, **opts),
                      Set.from_byte_chunks([raw[:1], raw[1:]], count=len(values), **opts)]:
                self.assertEqual(list(s), sorted(set(values)))
                report = s.explain()
                self.assertEqual(report["width"], width)
                self.assertEqual(report["length"], 511)
                self.assertEqual(report["cardinality"], 5)
                self.assertEqual(report["packed_bytes"], 5*n)
                self.assertEqual(report["layout"], stock.layout)
                self.assertEqual(report["retained_bytes"], s.retained_bytes)
                self.assertTrue(report["strategy"])
                self.assertEqual(s.range_count(8, 510), 2)
                self.assertEqual(s.range_count(510, 511), 1)
                self.assertEqual(s.range_count(511, 511), 0)
            self.assertEqual(Set(values, width=width, layout="regional").layout, "regional")

    def test_refusals_precede_consumption(self):
        def fail():
            self.fail("invalid options should fail before input is pulled")
            yield 0
        for kw in [dict(layout="typo"), dict(search="typo"), dict(max_workers=0)]:
            with self.assertRaises(ValueError):
                Set(fail(), width=32, **kw)
        with self.assertRaises(ImportRefused):
            Set([1, 2], width=1024, max_bytes=255)
        with self.assertRaises(ImportRefused):
            Set.from_bytes(bytes(128), width=1024, max_bytes=1)
        self.assertEqual(Set([1, 1], width=1024, max_bytes=128).cardinality(), 1)

    def test_symbolic_rules_and_bounds(self):
        for width in (2, 4, 6, 8):
            mid = width // 2
            for length in (0, 1, (1<<width)-1, 1<<width):
                opts = dict(width=width, length=length)
                equal = Set.equal_halves(**opts)
                rules = [(equal, [i for i in range(length) if i >> mid == i % (1 << mid)]),
                         (Set.full(**opts), list(range(length)))]
                for bit in range(width):
                    rules.append((Set.bit(bit, **opts), [i for i in range(length)
                                                        if i & (1 << (width-bit-1))]))
                for s, expected in rules:
                    self.assertEqual(s.first(length), expected)
                    self.assertEqual(s.range_count(0, length), len(expected))
                    self.assertEqual(s.range_count(length//2, length),
                                     sum(i >= length//2 for i in expected))
                    with self.assertRaises(ValueError):
                        s.range_count(1, 0)
                    with self.assertRaises(ValueError):
                        s.range_count(0, length+1)
        with self.assertRaises(ValueError):
            Set.equal_halves(width=3)
        with self.assertRaises(ValueError):
            Set.bit(32, width=32)
        with self.assertRaises(TypeError):
            Set.bit(True, width=32)

    def test_symbolic_storage_estimates_are_exact_integers(self):
        top = 1 << 1024
        s = Set.full(width=1024)
        report = s.explain()
        self.assertEqual(report["packed_bytes"], top*128)
        self.assertIsNone(report["retained_bytes"])
        self.assertEqual(s.range_count(top-4, top), 4)
        self.assertEqual(Set.equal_halves(width=1024).cardinality(), 1<<512)
        self.assertEqual(Set.bit(0, width=1024).count_below(top//2), 0)
        self.assertEqual(Set.bit(1023, width=1024).first(3), [1, 3, 5])

    def test_goals_preserve_answers_and_charge_live_inputs(self):
        x = Set(range(512), width=1024, layout="packed")
        self.assertEqual(x.optimize(max_bytes=x.retained_bytes).layout, "packed")
        with self.assertRaises(ImportRefused):
            x.optimize(max_bytes=x.retained_bytes-1)
        with self.assertRaises(ValueError):
            x.optimize(for_="unknown")
        with self.assertRaisesRegex(ValueError, "finite"):
            Set.odd_parity(width=1024).optimize()
        small, fast = x.optimize(), x.optimize(for_="membership")
        self.assertLess(small.retained_bytes, x.retained_bytes)
        self.assertEqual(list(fast), list(small))
        self.assertEqual(x.layout, "packed")
        result = fast & small
        self.assertEqual(result.optimize(), x)
        with self.assertRaises(ImportRefused):
            result.optimize(max_bytes=512*128)
        self.assertEqual(x, small)
