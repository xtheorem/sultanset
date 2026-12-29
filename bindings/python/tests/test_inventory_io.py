import tempfile
import unittest
from pathlib import Path

from sultanset import Builder, ImportRefused, Set


class Inventory(unittest.TestCase):
    def test_batch_counts(self):
        values = [set(range(i, 20_000, i)) for i in (2, 3, 7)]
        sets = [Set(v, width=32) for v in values]
        pairs = [(0, 1), (2, 0), (1, 1), (0, 2), (1, 2)] * 20
        expected = [len(values[i] & values[j]) for i, j in pairs]
        for cap in (None, 1, 3):
            self.assertEqual(
                Set.intersection_counts(iter(sets), iter(pairs), max_workers=cap),
                expected,
            )
        self.assertEqual(Set.intersection_counts([], []), [])

    def test_batch_symbolic_and_reopened(self):
        full = ~Set(width=1024)
        parity = Set.odd_parity(width=1024)
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "keys"
            Set([0, 1, 3, 1 << 1023], width=1024).save(p)
            stocks = [full, parity, Set.load(p), Set([1, 2, 3], width=1024)]
            self.assertEqual(
                Set.intersection_counts(stocks, [(0, 0), (1, 0), (1, 2), (2, 3)]),
                [1 << 1024, 1 << 1023, 2, 2],
            )

    def test_batch_invalid(self):
        sets = [Set(width=8), Set(width=8, length=200)]
        for exc, pair in [(IndexError, (0, 2)), (ValueError, (0, 1)),
                          (ValueError, (-1, 0)), (TypeError, (True, 1))]:
            with self.assertRaises(exc):
                Set.intersection_counts(sets, [(0, 0), pair])
        with self.assertRaises(ValueError):
            Set.intersection_counts(sets, [], max_workers=0)
        with self.assertRaises(TypeError):
            Set.intersection_counts(sets, [], max_workers=True)
        with self.assertRaises(TypeError):
            Set.intersection_counts([1], [])

    def test_atomic_batches(self):
        b = Builder(width=9, length=400, max_batch_bytes=6)
        b.update([399, 2, 2])
        with self.assertRaises(ValueError):
            b.update([3, 400])
        with self.assertRaises(ImportRefused):
            b.difference_update(range(4))
        with self.assertRaises(TypeError):
            b.update(b"123")

        def broken():
            yield 5
            raise LookupError()

        with self.assertRaises(LookupError):
            b.update(broken())
        b.difference_update([399, 42])
        first = b.finish()
        self.assertEqual(list(first), [2])
        self.assertEqual(first.length, 400)
        self.assertEqual(list(b.finish()), [])
        b.update([7])
        self.assertEqual(list(b.finish()), [7])
        self.assertEqual(list(first), [2])

    def test_builder_order(self):
        b = Builder(width=1024)
        b.difference_update([0])
        for i in range(500):
            b.update([i, i])
        b.difference_update(range(100, 200))
        b.difference_update([42])
        b.update([42, 150])
        self.assertEqual(list(b.finish()), sorted(set(range(500)) - set(range(100, 200)) | {150}))

    def test_unsorted_bytes(self):
        self.assertEqual(list(Set.from_bytes(bytes([1, 0, 0, 2, 1, 0]), width=9)), [2, 256])
        for data in [b"1", bytes([2, 0]), bytes([1, 0])]:
            with self.assertRaises(ValueError):
                Set.from_bytes(data, width=9, length=256)

    def test_explain_and_retry(self):
        raw = b"".join(i.to_bytes(128, "big") for i in range(256))
        with self.assertRaises(ImportRefused):
            Set.from_sorted_bytes_explained(raw, width=1024, max_bytes=len(raw)-1)
        s, offers = Set.from_sorted_bytes_explained(raw, width=1024)
        self.assertEqual(offers[s.layout][1], "Selected")
        self.assertEqual(offers["packed"], (len(raw), "Larger"))
        other, forced = Set.from_sorted_bytes_explained(raw, width=1024, layout="packed")
        self.assertEqual(forced["packed"][1], "Selected")
        self.assertEqual(other, s)

    def test_snapshot(self):
        with tempfile.TemporaryDirectory() as tmp:
            for i, stock in enumerate([
                Set(width=1, length=0), Set(range(256), width=1024),
                Set([0, 7, 255], width=8), Set([100], width=13, length=102),
                Set.odd_parity(width=1024), ~Set([1, 3], width=1024)
            ]):
                path = Path(tmp) / str(i)
                stock.save(path)
                with self.assertRaises(FileExistsError):
                    stock.save(path)
                copy = Set.load(str(path))
                self.assertEqual(copy.length, stock.length)
                self.assertEqual(copy.width, stock.width)
                self.assertEqual(copy.cardinality(), stock.cardinality())
                self.assertEqual(copy.first(5), stock.first(5))
                wire = path.read_bytes()
                with self.assertRaises(OverflowError):
                    Set.load(path, max_bytes=len(wire)-1)
                path.write_bytes(wire[:-1] + bytes([wire[-1] ^ 1]))
                with self.assertRaises(ValueError):
                    Set.load(path)

    def test_limits(self):
        stock = Set(range(4096), width=1024)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "bounded"
            for limits in [dict(max_key_bytes=4096*128-1), dict(max_bytes=17)]:
                with self.assertRaises(OverflowError):
                    stock.save(path, **limits)
                self.assertFalse(path.exists())
            stock.save(path)
            with self.assertRaises(OverflowError):
                Set.load(path, max_key_bytes=4096*128-1)
            with self.assertRaises(TypeError):
                Set.load(path, max_bytes=True)
