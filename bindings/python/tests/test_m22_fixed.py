"""The capacity is a count of distinct live members, independent of width."""
import unittest

from sultanset import Builder, FixedSet, MutableSet, Set


class MaintenanceTests(unittest.TestCase):
    def test_trim_budget_is_separate_and_shared_across_batch(self):
        for mode in ("manual", "auto"):
            live = MutableSet(width=32, optimization=mode, max_conversion_bytes=0,
                              auto_compact_bytes=1024)
            offsets = (0, 1 << 16)
            live.update(base + k for base in offsets for k in range(1024))
            before = live.explain()["retained_bytes"]
            live.difference_update(base + k for base in offsets for k in range(256, 1024))
            info = live.explain()
            self.assertEqual(info["compactions"], 1)
            self.assertEqual(info["compaction_bytes"], 1024)
            self.assertEqual(info["retained_bytes"], before - 1024)
            self.assertEqual(info["conversions"], 0)
            self.assertEqual(list(live.freeze()), [b + k for b in offsets for k in range(256)])
            self.assertEqual(live.compact(max_bytes=1024), 2048)
            self.assertEqual(live.explain()["compactions"], 3)
        with self.assertRaises(ValueError):
            MutableSet(width=8, auto_compact_bytes=-1)

    def test_builder_worker_cap(self):
        for cap in (None, 1, 4):
            batch = Builder(width=1024, max_workers=cap)
            batch.update([2**1023, 3, 1, 3])
            batch.difference_update([1, 2])
            self.assertEqual(list(batch.finish()), [3, 2**1023])
        with self.assertRaises(ValueError):
            Builder(width=32, max_workers=0)


class FixedTests(unittest.TestCase):
    def test_bounded_window(self):
        for width in (1, 7, 8, 9, 32, 65, 128, 129, 1023, 1024):
            last = (1 << width) - 1
            s = FixedSet((n for n in [last, 0, last]), width=width, capacity=2)
            self.assertEqual((s.width, s.length, s.capacity), (width, last + 1, 2))
            s.add(0)
            if last > 1:
                with self.assertRaisesRegex(OverflowError, "full"):
                    s.add(1)
                s.discard(1)
            with self.assertRaises(OverflowError):
                s.freeze(limit=1)
            saved = s.freeze(limit=2)
            self.assertEqual(list(saved), [0, last])
            s.discard(last)
            self.assertNotIn(last, s)
            s.add(1)
            self.assertIn(1, s)
            self.assertEqual(s.cardinality(), len(s))
            self.assertEqual(list(s.freeze()), [0, 1])
            s.clear()
            self.assertFalse(s)
            self.assertEqual(list(s.freeze(limit=0)), [])
            self.assertEqual(s.capacity, 2)
            s.add(last)
            self.assertEqual(list(s.freeze()), [last])
            self.assertEqual(list(saved), [0, last])

    def test_refusal_precedence_and_clip(self):
        top = 2**1000 + 7
        s = FixedSet([top - 1], width=1024, length=top, capacity=1)
        for op in (s.add, s.discard, s.__contains__):
            for key in (-1, top, 2**1024):
                with self.assertRaises(ValueError):
                    op(key)
            for key in (True, "9", 3.5):
                with self.assertRaises(TypeError):
                    op(key)
        self.assertEqual(list(s.freeze()), [top - 1])
        self.assertEqual(s.freeze().length, top)

    def test_empty_and_bad_input(self):
        with self.assertRaises(OverflowError):
            FixedSet(width=32, capacity=0).add(0)
        with self.assertRaises(ValueError):
            FixedSet(width=1, capacity=0, length=0).add(0)
        with self.assertRaises(OverflowError):
            FixedSet(range(3), width=2, capacity=2)
        with self.assertRaises(ValueError):
            FixedSet(width=8, capacity=-1)
        with self.assertRaises(TypeError):
            FixedSet(width=8, capacity=True)
        with self.assertRaises(TypeError):
            FixedSet(b"ab", width=8, capacity=2)
        with self.assertRaises(ValueError):
            FixedSet(Set([1], width=8), width=9, capacity=1)

    def test_index_called_once_even_when_full(self):
        class Indexed:
            calls = 0
            def __index__(self):
                self.calls += 1
                return self.calls

        key = Indexed()
        s = FixedSet(width=8, capacity=1)
        s.add(key)
        with self.assertRaises(OverflowError):
            s.add(key)
        self.assertEqual(key.calls, 2)
        self.assertEqual(list(s.freeze()), [1])
