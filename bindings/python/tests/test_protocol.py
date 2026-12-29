"""Boundary, lifetime and algebra checks against independent Python answers."""
import operator
import sys
import unittest
from concurrent.futures import ThreadPoolExecutor

from sultanset import ImportRefused, Set


class Protocol(unittest.TestCase):
    def test_exhaustive(self):
        sets = []
        for mask in range(32):
            values = {i for i in range(5) if mask & (1 << i)}
            a = Set(values, width=3, length=5)
            sets.append((a, values))
            self.assertEqual((~a).first(6), sorted(set(range(5)) - values))
            self.assertEqual(a.to_sorted_bytes(limit=5), bytes(sorted(values)))
            self.assertEqual(bool(a), bool(values))
        for a, x in sets:
            for b, y in sets:
                self.assertEqual(a == b, x == y)
                self.assertEqual(a.intersection_count(b), len(x & y))
                for op in (operator.or_, operator.and_, operator.xor, operator.sub):
                    result = op(a, b)
                    self.assertEqual(result.first(6), sorted(op(x, y)))
                    self.assertEqual(result.to_sorted_bytes(limit=5), bytes(sorted(op(x, y))))

    def test_invalid_input(self):
        for bad in (True, 0.0, "3", None, object()):
            with self.assertRaises(TypeError):
                Set([bad], width=5)
            with self.assertRaises(TypeError):
                Set(width=bad)
        for key in (-1, 10, 1 << 1024):
            with self.assertRaises(ValueError):
                Set([key], width=4, length=10)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(b"\x01\x01", width=8)
        with self.assertRaises(TypeError):
            Set.from_sorted_bytes(bytearray([1]), width=8)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(b"", width=8, layout="typo")
        with self.assertRaises(ImportRefused):
            Set.from_sorted_bytes(b"12", width=8, max_bytes=1)

    def test_protocol(self):
        a = Set([2], width=3)
        self.assertNotEqual(a, Set([2], width=4))
        self.assertNotEqual(a, {2})
        with self.assertRaises(TypeError):
            hash(a)
        with self.assertRaises(AttributeError):
            a.width = 2
        for op in (operator.or_, operator.and_, operator.xor, operator.sub):
            with self.assertRaises(TypeError):
                op({1}, a)
            with self.assertRaises(TypeError):
                op(a, {1})
            with self.assertRaises(ValueError):
                op(a, Set([2], width=3, length=4))
        self.assertEqual(len(~Set(width=64, length=sys.maxsize)), sys.maxsize)
        with self.assertRaises(OverflowError):
            len(~Set(width=64, length=sys.maxsize + 1))
        self.assertTrue(~Set(width=1024))
        self.assertEqual(Set.odd_parity(width=1024).select(1 << 2048), None)
        with self.assertRaises(OverflowError):
            (~Set(width=1024)).to_sorted_bytes(limit=4)

    def test_pages(self):
        for n in (0, 1, 255, 256, 257, 512, 1024):
            values = list(range(1024 - n, 1024))
            it = iter(Set(values, width=10))
            self.assertEqual(list(it), values)
            self.assertEqual(list(it), [])
        with self.assertRaises(TypeError):
            iter(Set.odd_parity(width=8))
        a = Set([1, 4, 9], width=9, length=10)
        self.assertEqual(a.contains_many(bytes([0, 9, 0, 2, 0, 9])), [True, False, True])
        for bad in (bytes([0]), bytes([0, 1, 0, 10])):
            with self.assertRaises(ValueError):
                a.contains_many(bad)
        self.assertEqual(a.first(0), [])
        with self.assertRaises(OverflowError):
            a.members(0, 10, limit=2)

    def test_shared_inputs(self):
        data = bytes(range(256))
        a = Set.from_sorted_bytes(data, width=8)
        with ThreadPoolExecutor(4) as pool:
            for result in pool.map(a.contains_many, [data] * 20):
                self.assertEqual(result, [True] * len(data))

    def test_index_overflow_preserves_user_exception(self):
        failure = OverflowError("input source overflow")

        class Broken:
            def __index__(self):
                raise failure

        ids = Set([1], width=1024)
        for call in (lambda: Set([Broken()], width=8),
                     lambda: Broken() in ids,
                     lambda: ids.contains_integers([Broken()]),
                     lambda: ids.select(Broken()),
                     lambda: ids.first(Broken())):
            with self.assertRaises(OverflowError) as caught:
                call()
            self.assertIs(caught.exception, failure)
        with self.assertRaises(ValueError):
            ids.select(-1)

    def test_integer_protocol_and_relations(self):
        class Key:
            def __index__(self):
                return 7
        a = Set([Key(), 7], width=10)
        b = Set([1, 7], width=10)
        self.assertIn(Key(), a)
        self.assertTrue(a <= b and a < b and b > a and b >= a)
        self.assertTrue(a.issubset(b) and a.isdisjoint(~b))
        self.assertFalse(a < a)
        self.assertIsInstance(a.retained_bytes, int)
        self.assertIsNone((~a).retained_bytes)
        for data in (b"ab", bytearray(b"ab"), "ab", memoryview(b"ab")):
            with self.assertRaisesRegex(TypeError, "from_sorted_bytes"):
                Set(data, width=16)
        huge = Set.odd_parity(width=1024)
        self.assertLess(len(repr(huge)), 110)
        with self.assertRaisesRegex(OverflowError, "cardinality"):
            len(huge)
        with self.assertRaises(OverflowError):
            huge.first(1 << 100)
        self.assertEqual(a.first(1 << 100), [7])
        with self.assertRaises(ImportRefused):
            Set.from_sorted_bytes(b"0", width=8, max_bytes=0)
