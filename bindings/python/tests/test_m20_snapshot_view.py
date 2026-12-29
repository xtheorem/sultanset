import bisect
import random
import tempfile
import threading
import unittest
from pathlib import Path

from sultanset import Set


class SnapshotViewTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "keys"

    def stock(self, values, **domain):
        self.path.unlink(missing_ok=True)
        Set(values, **domain).save(self.path)
        return sorted(values)

    def test_answers(self):
        rng = random.Random(20)
        cases = [
            (set(), dict(width=9)),
            ({0}, dict(width=1024)),
            ({7 * i for i in range(3000)}, dict(width=64, length=21_000)),
            ({(1 << 900) + (rng.getrandbits(30) << 200) for _ in range(3000)}, dict(width=1024)),
            ({rng.getrandbits(129) for _ in range(500)}, dict(width=129)),
        ]
        for values, domain in cases:
            keys = self.stock(values, **domain)
            end = domain.get("length", 1 << domain["width"])
            size = (domain["width"] + 7) // 8
            probes = [0, end - 1, *(rng.randrange(end) for _ in range(50))]
            probes += [p for k in keys[::29] for p in (k, max(k - 1, 0), min(k + 1, end - 1))]
            for budget in (0, 100, None):
                with Set.open(self.path, max_index_bytes=budget) as view:
                    self.assertEqual((view.width, view.length), (domain["width"], end))
                    self.assertEqual((len(view), view.cardinality()), (len(keys),) * 2)
                    self.assertEqual(view.encoded_bytes, self.path.stat().st_size)
                    self.assertLessEqual(view.index_bytes, 1 << 20 if budget is None else budget)
                    expected = [p in values for p in probes]
                    self.assertEqual([p in view for p in probes], expected)
                    self.assertEqual(view.contains_integers(probes), expected)
                    wire = b"".join(p.to_bytes(size) for p in probes)
                    self.assertEqual(view.contains_many(wire), expected)
                    for p in probes:
                        self.assertEqual(view.count_below(p), bisect.bisect_left(keys, p))
                    self.assertEqual(view.count_below(end), len(keys))
                    self.assertEqual(view.range_count(0, end), len(keys))
                    for a, b in zip(probes, probes[1:]):
                        lo, hi = min(a, b), max(a, b)
                        inside = bisect.bisect_left(keys, hi) - bisect.bisect_left(keys, lo)
                        self.assertEqual(view.range_count(lo, hi), inside)
                    for i in range(0, len(keys), 37):
                        self.assertEqual(view.select(i), keys[i])
                    self.assertIsNone(view.select(len(keys)))
                    self.assertIsNone(view.select(1 << 2000))

    def test_argument_errors(self):
        self.stock({1, 5}, width=8, length=10)
        view = Set.open(self.path)
        for bad in (-1, 10, 256):
            with self.assertRaises(ValueError):
                bad in view
        for bad in (True, "1", 1.0):
            with self.assertRaises(TypeError):
                bad in view
        for call in (lambda: view.count_below(11), lambda: view.contains_many(b"\x0a"),
                     lambda: view.select(-1), lambda: view.range_count(0, 11),
                     lambda: view.range_count(6, 5), lambda: view.range_count(-1, 5)):
            with self.assertRaises(ValueError):
                call()
        with self.assertRaises(TypeError):
            view.contains_integers(b"\x01")

    def test_close(self):
        self.stock({1, 5}, width=8)
        with Set.open(self.path) as view:
            self.path.unlink()
            self.assertIn(5, view)
            self.assertFalse(view.closed)
        self.assertTrue(view.closed)
        view.close()
        self.assertEqual(repr(view), "SnapshotView(closed)")
        for use in (lambda: 5 in view, lambda: len(view), lambda: view.width,
                    lambda: view.select(0), lambda: view.count_below(0),
                    lambda: view.range_count(0, 0),
                    lambda: view.contains_many(b""), view.__enter__):
            with self.assertRaisesRegex(ValueError, "closed"):
                use()
        self.stock({1, 5}, width=8)
        with self.assertRaises(KeyError):
            with Set.open(self.path) as view:
                raise KeyError
        self.assertTrue(view.closed)

    def test_close_during_a_batch(self):
        self.stock(range(0, 60_000, 3), width=256)
        view = Set.open(self.path)
        wire = b"".join(i.to_bytes(32) for i in range(60_000)) * 5
        out = []
        worker = threading.Thread(target=lambda: out.append(view.contains_many(wire)))
        worker.start()
        view.close()
        worker.join()
        # Either the batch started first and completed, or it was refused.
        if out:
            self.assertEqual(sum(out[0]), 100_000)

    def test_refusals(self):
        self.stock(range(5000), width=1024)
        size = self.path.stat().st_size
        # Set.load needs 640,000 expanded bytes. The view has no such limit.
        Set.open(self.path, max_bytes=size)
        with self.assertRaises(OverflowError):
            Set.open(self.path, max_bytes=size - 1)
        wire = self.path.read_bytes()
        for i in (0, 5, 20, size // 2, size - 1):
            self.path.write_bytes(wire[:i] + bytes([wire[i] ^ 1]) + wire[i + 1:])
            with self.assertRaises(ValueError):
                Set.open(self.path)
        for other in (~Set([1], width=8), Set.odd_parity(width=8)):
            self.path.unlink()
            other.save(self.path)
            with self.assertRaisesRegex(ValueError, "Set.load"):
                Set.open(self.path)
        with self.assertRaisesRegex(ValueError, "regular"):
            Set.open(self.path.parent)
        self.path.unlink()
        with self.assertRaises(FileNotFoundError):
            Set.open(self.path)


if __name__ == "__main__":
    unittest.main()
