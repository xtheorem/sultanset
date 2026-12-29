"""Runtime width, clipped ranges and explicit fixed layout selection."""
import unittest

from sultanset import FixedSet, MutableSet, Set


class IndexedTests(unittest.TestCase):
    def test_order_and_slot_reuse(self):
        for width in (1, 7, 8, 9, 17, 32, 64, 65, 128, 256, 513, 1024):
            stop = (1 << width) - 1
            for layout in ("packed", "indexed", "regional"):
                s = FixedSet(width=width, capacity=7, length=stop, layout=layout)
                expected = set()
                for step in range(150):
                    x = (step * 107) % min(stop, 19)
                    if step % 3 == 0:
                        x = stop - 1 - x
                    if step % 11 == 0:
                        s.clear()
                        expected.clear()
                    if step % 4 == 1:
                        s.discard(x)
                        expected.discard(x)
                    elif len(expected) == 7 and x not in expected:
                        with self.assertRaises(OverflowError):
                            s.add(x)
                    else:
                        s.add(x)
                        expected.add(x)
                        s.add(x)
                    self.assertEqual(x in s, x in expected)
                    self.assertEqual(s.layout, layout)
                    self.assertEqual((s.capacity, s.length, len(s)), (7, stop, len(expected)))
                    self.assertEqual(s.to_sorted_bytes(limit=len(s)), b"".join(
                        n.to_bytes((width + 7) // 8, "big") for n in sorted(expected)))
                for op in (s.add, s.discard, s.__contains__):
                    with self.assertRaises(ValueError):
                        op(stop)
                    with self.assertRaises(TypeError):
                        op(False)
                frozen = s.freeze()
                s.clear()
                self.assertEqual(list(frozen), sorted(expected))
                self.assertEqual(frozen.length, stop)

    def test_export_limits_and_independence(self):
        top = 1 << 1023
        keys = [top, 0, 7, top, 1]
        for s in (FixedSet(keys, width=1024, capacity=4),
                  FixedSet(keys, width=1024, capacity=4, layout="indexed"),
                  FixedSet(keys, width=1024, capacity=4, layout="regional"),
                  MutableSet(keys, width=1024)):
            with self.assertRaises(OverflowError):
                s.to_sorted_bytes(limit=3)
            with self.assertRaises(OverflowError):
                s.freeze(limit=3)
            data = s.to_sorted_bytes(limit=4)
            s.discard(0)
            self.assertEqual(list(Set.from_sorted_bytes(data, width=1024)), sorted(set(keys)))
            self.assertEqual(s.to_sorted_bytes(limit=2**100), s.freeze().to_sorted_bytes(limit=3))

    def test_capacity_and_layout(self):
        self.assertEqual(FixedSet(width=1024, capacity=0).layout, "packed")
        with self.assertRaises(ValueError):
            FixedSet(width=32, capacity=1, layout="auto")
        with self.assertRaises(OverflowError):
            FixedSet(width=32, capacity=2**32, layout="indexed")
        s = FixedSet(width=9, capacity=0, layout="indexed")
        self.assertEqual(s.to_sorted_bytes(limit=0), b"")
        with self.assertRaises(OverflowError):
            s.add(0)
        with self.assertRaises(ValueError):
            s.add(512)
        with self.assertRaises(AttributeError):
            s.layout = "packed"
