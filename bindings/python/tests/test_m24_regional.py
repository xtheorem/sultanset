"""Python-facing contracts for the opt-in block index."""
import sys
import unittest

from sultanset import FixedSet, Set


class RegionalTests(unittest.TestCase):
    def test_preflight_without_constructing(self):
        size = FixedSet.required_bytes
        for width in (1, 17, 64, 127, 1024):
            for n in (0, 1, 63, 128, 129, 4096):
                key_bytes = n * ((width + 7) // 8)
                self.assertEqual(size(width=width, capacity=n), key_bytes)
                self.assertEqual(size(width=width, capacity=n, layout="indexed"), key_bytes + 4*n)
                extra = size(width=width, capacity=n, layout="regional") - key_bytes
                self.assertEqual(extra, size(width=8, capacity=n, layout="regional") - n)
                self.assertEqual(extra % 4, 0)
                self.assertGreaterEqual(extra, 4*n)
        self.assertEqual(size(width=1024, capacity=0, layout="regional"), 0)
        if sys.maxsize > 2**32:
            self.assertGreater(size(width=1024, capacity=2**32-1, layout="regional"), 2**38)
        with self.assertRaises(OverflowError):
            size(width=1024, capacity=sys.maxsize)
        for make in (FixedSet, size):
            with self.assertRaises(OverflowError):
                make(width=32, capacity=2**32, layout="regional")
            with self.assertRaises(ValueError):
                make(width=1, capacity=1, layout="auto")
            with self.assertRaises(TypeError):
                make(width=1, capacity=True, layout="regional")

    def test_high_prefix_drain_reuse_and_freeze(self):
        top = 2**1024 - 1
        n = 1025
        s = FixedSet(width=1024, length=top, capacity=n, layout="regional")
        for step in (1, 512, 1024):
            keys = [top - 1 - (i*step % n) for i in range(n)]
            for key in keys:
                s.add(key)
            s.add(keys[-1])
            with self.assertRaises(OverflowError):
                s.add(0)
            with self.assertRaises(ValueError):
                s.add(top)
            snapshot = s.freeze(limit=n)
            self.assertEqual(snapshot.length, top)
            self.assertEqual(s.to_sorted_bytes(limit=n), snapshot.to_sorted_bytes(limit=n))
            for key in reversed(keys):
                self.assertIn(key, s)
                s.discard(key)
                self.assertNotIn(key, s)
            self.assertEqual(len(s), 0)
            self.assertEqual(list(snapshot), sorted(keys))
            self.assertEqual((s.layout, s.capacity), ("regional", n))
        s.add(1)
        s.clear()
        self.assertEqual(s.to_sorted_bytes(limit=0), b"")

    def test_clipped_input_and_wrong_domain(self):
        ids = Set(range(513), width=17, length=513)
        with self.assertRaises(ValueError):
            FixedSet(ids, width=17, capacity=513, layout="regional")
        s = FixedSet(ids, width=17, length=513, capacity=513, layout="regional")
        self.assertEqual(list(s.freeze()), list(range(513)))
        with self.assertRaises(OverflowError):
            FixedSet(range(513), width=17, capacity=512, layout="regional")
