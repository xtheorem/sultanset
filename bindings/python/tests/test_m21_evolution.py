"""Mutable maintenance, explicit widening and file lifecycle against Python sets."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from sultanset import ImportRefused, MutableSet, Set


class Evolution(unittest.TestCase):
    def test_explicit_compaction_budget_is_shared_across_regions(self):
        for mode in ("manual", "auto"):
            s = MutableSet(width=32, optimization=mode, max_conversion_bytes=0)
            for start in (0, 65536):
                s.update(range(start, start + 1024))
            before = s.explain()["retained_bytes"]
            for start in (0, 65536):
                s.difference_update(range(start + 256, start + 1024))
            self.assertEqual(s.explain()["retained_bytes"], before)
            self.assertEqual(s.compact(), 0)
            self.assertEqual(s.compact(max_bytes=511), 0)
            for _ in range(2):
                released = s.compact(max_bytes=512)
                self.assertGreaterEqual(released, 1536)
                before -= released
                self.assertEqual(s.explain()["retained_bytes"], before)
            self.assertEqual(s.compact(max_bytes=4096), 0)
            self.assertEqual(s.explain()["conversions"], 0)
            self.assertEqual(list(s.freeze()), [*range(256), *range(65536, 65792)])

    def test_local_maintenance(self):
        top = 1 << 1023
        stock = MutableSet(width=1024)
        stock.update(range(6000))
        stock.update(range(top, top + 6000))
        self.assertEqual(stock.explain()["optimization"], "manual")
        self.assertEqual(stock.explain()["dense_regions"], 0)
        self.assertEqual(stock.optimize(max_bytes=8191), 0)
        self.assertEqual(stock.optimize(max_bytes=8192), 1)
        self.assertEqual(stock.optimize(), 1)
        self.assertEqual(stock.optimize(), 0)
        info = stock.explain()
        self.assertEqual(info["conversion_bytes"], 16384)
        self.assertEqual(info["dense_regions"], 2)
        stock.difference_update(range(1, 6000))
        self.assertEqual(stock.explain()["dense_regions"], 2)
        self.assertEqual(stock.optimize(), 1)
        self.assertEqual(stock.explain()["dense_regions"], 1)
        frozen = stock.freeze(limit=6001)
        stock.discard(0)
        stock.discard(0)
        self.assertIn(0, frozen)
        self.assertNotIn(0, stock)
        self.assertEqual(stock.explain()["regions"], 1)
        self.assertEqual(list(frozen), [0, *range(top, top + 6000)])
        with self.assertRaises(OverflowError):
            stock.freeze(limit=5999)

    def test_auto_conversions_are_bounded_and_edit_driven(self):
        s = MutableSet(range(6000), width=32, optimization="auto")
        self.assertEqual(s.explain()["dense_regions"], 1)
        for _ in range(50):
            s.add(0)
            s.discard(7777)
            self.assertIn(0, s)
        self.assertEqual(s.explain()["conversions"], 1)
        s.difference_update(range(5000))
        self.assertEqual(s.explain()["dense_regions"], 0)
        self.assertEqual(list(s.freeze()), list(range(5000, 6000)))
        capped = MutableSet(width=32, optimization="auto", max_conversion_bytes=8192)
        capped.update([*range(6000), *range(65536, 65536 + 6000)])
        self.assertEqual(capped.explain()["conversions"], 1)
        self.assertEqual(capped.optimize(), 1)
        zero = MutableSet(range(7000), width=32, optimization="auto", max_conversion_bytes=0)
        self.assertEqual(zero.optimize(), 0)
        self.assertEqual(zero.optimize(max_bytes=8192), 1)

    def test_clipping_and_atomic_inputs(self):
        s = MutableSet([4], width=13, length=5003, max_batch_bytes=6)
        self.assertEqual((s.length, s.width), (5003, 13))
        for method in (s.update, s.difference_update):
            with self.assertRaises(ValueError):
                method([4, 0, 5003])
            with self.assertRaises(ImportRefused):
                method([4] * 4)
            with self.assertRaises(TypeError):
                method([4, True])
            self.assertEqual(list(s.freeze()), [4])
        for key in (-1, 5003, 8192):
            with self.assertRaises(ValueError):
                s.add(key)
            with self.assertRaises(ValueError):
                _ = key in s
        with self.assertRaises(ValueError):
            MutableSet(width=13, optimization="fast")
        with self.assertRaises(ValueError):
            MutableSet(Set.full(width=1024), width=1024)
        with self.assertRaises(ValueError):
            s.update(Set([1], width=13))
        with self.assertRaises(ImportRefused):
            s.update(Set(range(4), width=13, length=5003))
        s.update(Set([1, 2], width=13, length=5003))
        s.difference_update(s.freeze())
        self.assertFalse(s)
        self.assertFalse(MutableSet(width=1, length=0))

    def test_phases_and_equivalence(self):
        for width in (1, 7, 8, 9, 17, 32, 128, 1024):
            for mode in ("manual", "auto"):
                s = MutableSet(width=width, optimization=mode)
                expected = set()
                end = 1 << width
                for i in range(5):
                    batch = [((v * 40503) ^ (end - 1)) % end for v in range(i * 100, i * 100 + 400)]
                    s.update(iter(batch))
                    expected.update(batch)
                    s.difference_update(batch[::5])
                    expected.difference_update(batch[::5])
                    s.optimize()
                    self.assertEqual(len(s), len(expected))
                    self.assertEqual(list(s.freeze()), sorted(expected))
                    self.assertEqual([v in s for v in batch], [v in expected for v in batch])

    def test_restore_widen_and_resume_edits(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "inventory.ssnp"
            values = [0, 17, 2**32 - 1]
            src = Set(values, width=32)
            src.save(path)
            with Set.open(path) as view:
                self.assertEqual(view.width, 32)
                self.assertIn(17, view)
            restored = Set.load(path)
            self.assertEqual(restored.layout, "packed")
            wide = restored.widen(128)
            self.assertEqual(wide, src.widen(128))
            self.assertEqual(list(wide), values)
            self.assertEqual(wide.length, 2**128)
            self.assertNotIn(2**32, wide)
            edits = MutableSet(wide, width=128)
            edits.add(2**127)
            self.assertEqual(list(edits.freeze().optimize()), [*values, 2**127])
            self.assertEqual(list(Set.load(path)), values)

    def test_widen_preserves_the_entire_domain(self):
        for width in (1, 7, 8, 32, 63, 127, 1023):
            last = 2**width - 1
            stock = Set([last, 0], width=width)
            self.assertEqual(list(stock.widen(1024)), [0, last])
            with self.assertRaises(ImportRefused):
                stock.widen(1024, max_bytes=0)
        clipped = Set([2], width=5, length=7)
        self.assertEqual(clipped.widen(5, length=9).length, 9)
        self.assertEqual(list(clipped.widen(128, length=7)), [2])
        for width, length in ((4, 7), (10, 6)):
            with self.assertRaises(ValueError):
                clipped.widen(width, length=length)
        with self.assertRaises(ValueError):
            Set.odd_parity(width=512).widen(1024)
        with self.assertRaises(ValueError):
            (~clipped).widen(10)
        self.assertEqual(list(Set(width=1, length=0).widen(9)), [])
