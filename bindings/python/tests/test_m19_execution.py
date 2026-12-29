"""Public Python execution paths, compared with Python integers and sets."""
import unittest

from sultanset import Set


class ExecutionTests(unittest.TestCase):
    def test_worker_caps_and_validation(self):
        keys = [(i * (2**1024 - 31)) % 2**1024 for i in range(5000)]
        raw = b"".join(i.to_bytes(128, "big") for i in keys + keys[:17])
        for cap in (None, 1, 4):
            direct = Set.from_bytes(raw, width=1024, max_workers=cap)
            streamed = Set.from_byte_chunks(
                [raw[:1], b"", raw[1:129], raw[129:]], width=1024,
                max_workers=cap, count=5017)
            self.assertEqual(direct, streamed)
            self.assertEqual(list(direct), sorted(keys))
        for constructor, arg in [(Set.from_bytes, b""), (Set.from_byte_chunks, [])]:
            for bad, exc in [(0, ValueError), (False, TypeError), (-1, ValueError)]:
                with self.assertRaises(exc):
                    constructor(arg, width=32, max_workers=bad)
        for width, length in [(1023, None), (1024, 100)]:
            with self.assertRaises(ValueError):
                Set.from_byte_chunks([bytes(256), b"\xff"*128], width=width, length=length)

    def test_binary_operations(self):
        a = set(range(0, 4000, 3)) | {4095}
        b = set(range(100, 4100, 5)) | {4095}
        def build(xs, layout):
            return Set.from_sorted_bytes(
                b"".join(x.to_bytes(128, "big") for x in sorted(xs)),
                width=1024, layout=layout)
        for layout in ("regional", "packed", "projected", "dense", "masked_list"):
            x, y = build(a, layout), build(b, "regional")
            for actual, expected in [(x & y, a & b), (x | y, a | b),
                                     (x - y, a - b), (x ^ y, a ^ b)]:
                self.assertEqual(list(actual), sorted(expected))
            self.assertEqual(list(x), sorted(a))
            self.assertEqual(list(y), sorted(b))
