"""Portable bytes assembled independently of SultanSet."""
import struct
import unittest

from sultanset import Set

LIMITS = dict(max_members=1024, max_bytes=4096)
SINGLE = struct.pack("<IIHHIH", 12346, 1, 0, 0, 16, 7)


class Portable(unittest.TestCase):
    def test_large_bounds_and_consistent_refusals(self):
        limits = dict(max_members=1 << 100, max_bytes=1 << 100)
        with self.assertRaises(ValueError):
            Set.from_roaring(SINGLE, width=1 << 100, **limits)
        ids = Set.from_roaring(SINGLE, width=32, **limits)
        for candidate in (ids, ids | ids):
            self.assertEqual(candidate.to_roaring(**limits), SINGLE)
            with self.assertRaisesRegex(OverflowError, "portable Roaring"):
                candidate.to_roaring(max_members=0, max_bytes=18)
        with self.assertRaisesRegex(OverflowError, "portable Roaring"):
            Set.odd_parity(width=32).to_roaring(max_members=1 << 32, max_bytes=100)

    def test_literal_bytes(self):
        wide = struct.pack("<QI", 1, 1 << 31) + SINGLE
        for width, data, member in [(32, SINGLE, 7), (64, wide, (1 << 63) + 7)]:
            ids = Set.from_roaring(data, width=width, **LIMITS)
            self.assertEqual(ids, Set([member], width=width))
            self.assertEqual(ids.to_roaring(**LIMITS), data)
            self.assertEqual((ids | ids).to_roaring(**LIMITS), data)
            self.assertEqual(ids.length, 1 << width)

    def test_limits(self):
        run = struct.pack("<IBHHHHH", 12347, 1, 0, 65535, 1, 0, 65535)
        with self.assertRaises(OverflowError):
            Set.from_roaring(run, width=32, **LIMITS)
        ids = Set.from_roaring(run, width=32, max_members=65536, max_bytes=15)
        self.assertEqual(ids.to_roaring(max_members=65536, max_bytes=15), run)
        for limits in (dict(max_members=65535, max_bytes=15),
                       dict(max_members=65536, max_bytes=14)):
            with self.assertRaises(OverflowError):
                ids.to_roaring(**limits)
            with self.assertRaises(OverflowError):
                Set.from_roaring(run, width=32, **limits)
        for width in (32, 64):
            with self.assertRaises(OverflowError):
                Set.odd_parity(width=width).to_roaring(**LIMITS)
            empty = Set(width=width)
            data = empty.to_roaring(max_members=0, max_bytes=8)
            self.assertEqual(Set.from_roaring(data, width=width, **LIMITS), empty)

    def test_domains_and_malformed_payloads(self):
        for ids in [Set(width=32, length=10), Set(width=64, length=1 << 32),
                    Set(width=1024), Set(width=8)]:
            with self.assertRaises(ValueError):
                ids.to_roaring(**LIMITS)
        for width, data in [(16, SINGLE), (64, SINGLE), (32, SINGLE[:-1]),
                            (32, SINGLE + b"extra")]:
            with self.assertRaises(ValueError):
                Set.from_roaring(data, width=width, **LIMITS)
        with self.assertRaises(TypeError):
            Set.from_roaring(bytearray(SINGLE), width=32, **LIMITS)
        with self.assertRaises(TypeError):
            Set(width=32).to_roaring(max_members=True, max_bytes=18)
        with self.assertRaises(TypeError):
            Set.from_roaring(SINGLE, width=32)
        with self.assertRaises(TypeError):
            Set(width=32).to_roaring()
