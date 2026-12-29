import random
import tempfile
import unittest
from pathlib import Path

from sultanset import Set


class SnapshotStream(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "keys"

    def test_frames_beyond_one_buffer(self):
        rng = random.Random(17)
        scattered = {rng.getrandbits(1024) for _ in range(3000)}
        clustered = {(1 << 1000) + 7 * i for i in range(40_000)}
        for values in (scattered, clustered):
            stock = Set(values, width=1024)
            stock.save(self.path)
            size = self.path.stat().st_size
            self.assertGreater(size, 65536)
            copy = Set.load(self.path, max_bytes=size, max_key_bytes=128 * len(values))
            self.assertEqual(copy.cardinality(), len(values))
            self.assertEqual(copy.first(len(values)), sorted(values))
            with self.assertRaises(OverflowError):
                Set.load(self.path, max_key_bytes=128 * len(values) - 1)
            self.path.unlink()

    def test_complement_and_rules(self):
        values = set(range(0, 200_000, 3))
        absent = ~Set(values, width=64)
        absent.save(self.path)
        copy = Set.load(self.path)
        self.assertEqual(copy.cardinality(), (1 << 64) - len(values))
        self.assertEqual(copy.first(4), [1, 2, 4, 5])
        self.path.unlink()
        combined = Set.odd_parity(width=16) | Set([0, 3], width=16)
        combined.save(self.path)
        expected = [i for i in range(1 << 16) if i.bit_count() % 2 or i in (0, 3)]
        self.assertEqual(Set.load(self.path).first(1 << 16), expected)

    def test_damage(self):
        Set(range(100_000), width=256).save(self.path)
        wire = self.path.read_bytes()
        self.assertGreater(len(wire), 65536)
        damaged = [wire[:-1], wire + b"\0", wire[:17], b""]
        for i in (0, 5, 10, 20, 70_000, len(wire) - 1):
            damaged.append(wire[:i] + bytes([wire[i] ^ 1]) + wire[i + 1:])
        for data in damaged:
            self.path.write_bytes(data)
            with self.assertRaises(ValueError):
                Set.load(self.path)

    def test_not_a_file(self):
        with self.assertRaisesRegex(ValueError, "regular"):
            Set.load(self.path.parent)
        with self.assertRaises(FileNotFoundError):
            Set.load(self.path)
