"""RoaringView against portable bytes assembled here and plain Python sets.

The encoder shares no code with SultanSet. Each test picks the container
kind, so arrays, bitmaps and runs meet in every pairing.
"""
import gc
import random
import struct
import sys
import threading
import unittest

from sultanset import RoaringView, Set

ANY = dict(max_members=1 << 70, max_bytes=1 << 70)


def container(values, as_runs):
    if as_runs:
        runs = []
        for v in values:
            if runs and runs[-1][0] + runs[-1][1] + 1 == v:
                runs[-1][1] += 1
            else:
                runs.append([v, 0])
        return struct.pack("<H", len(runs)) + b"".join(
            struct.pack("<HH", *run) for run in runs)
    if len(values) <= 4096:
        return struct.pack(f"<{len(values)}H", *values)
    bits = bytearray(8192)
    for v in values:
        bits[v >> 3] |= 1 << (v & 7)
    return bytes(bits)


def wire32(members, runs=lambda: False):
    groups = {}
    for m in sorted(members):
        groups.setdefault(m >> 16, []).append(m & 0xFFFF)
    n = len(groups)
    kinds = [bool(runs()) for _ in groups]
    bodies = [container(v, k) for v, k in zip(groups.values(), kinds)]
    heads = b"".join(struct.pack("<HH", high, len(v) - 1)
                     for high, v in groups.items())
    if any(kinds):
        flags = bytearray((n + 7) // 8)
        for i, kind in enumerate(kinds):
            flags[i >> 3] |= kind << (i & 7)
        out = struct.pack("<HH", 12347, n - 1) + bytes(flags) + heads
        stored = n >= 4
    else:
        out = struct.pack("<II", 12346, n) + heads
        stored = True
    if stored:
        offset = len(out) + 4 * n
        for body in bodies:
            out += struct.pack("<I", offset)
            offset += len(body)
    return out + b"".join(bodies)


def wire64(members, runs=lambda: False):
    buckets = {}
    for m in sorted(members):
        buckets.setdefault(m >> 32, set()).add(m & 0xFFFFFFFF)
    out = struct.pack("<Q", len(buckets))
    for high, low in buckets.items():
        out += struct.pack("<I", high) + wire32(low, runs)
    return out


def sample32(rng):
    out = set()
    bases = [0, 0xFFFF, 0x10000, 0x7FFFFFFF, 0xFFFE0000, 0xFFFF0000]
    for _ in range(rng.randrange(5)):
        base = rng.choice(bases) & ~0xFFFF
        shape = rng.randrange(4)
        if shape == 0:
            out.update(base | rng.randrange(1 << 16) for _ in range(30))
        elif shape == 1:
            start = base | rng.randrange(1 << 15)
            out.update(range(start, start + rng.randrange(9000) + 1))
        elif shape == 2:
            out.update(range(base, base + (1 << 16)))
        else:
            out.update(base | rng.randrange(1 << 16) for _ in range(5000))
    if rng.randrange(3) == 0:
        out.update((0, (1 << 32) - 1))
    return out


class Parity(unittest.TestCase):
    def test_collection_semantics(self):
        for width, encode in [(32, wire32), (64, wire64)]:
            empty = RoaringView(encode([]), width=width, **ANY)
            self.assertFalse(empty)
            self.assertEqual(len(empty), 0)
            values = [0, 1, 2, 55, 65536]
            dense = RoaringView(encode(values, lambda: True), width=width, **ANY)
            sparse = RoaringView(encode(values), width=width, **ANY)
            self.assertTrue(dense)
            self.assertEqual(len(dense), 5)
            self.assertEqual(dense, sparse)
            self.assertNotEqual(dense, RoaringView(encode(range(5)), width=width, **ANY))
            self.assertNotEqual(dense, object())
            with self.assertRaises(TypeError):
                hash(dense)
            with self.assertRaisesRegex(OverflowError, "max_members"):
                RoaringView(encode(values), width=width, max_members=4, max_bytes=4096)
            with self.assertRaisesRegex(OverflowError, "max_bytes"):
                RoaringView(encode(values), width=width, max_members=5, max_bytes=1)
        self.assertNotEqual(RoaringView(wire32([]), width=32, **ANY), empty)

    def check(self, width, encode, sample, rounds):
        rng = random.Random(0x20261228 + width)
        top = (1 << width) - 1
        previous = None
        for round in range(rounds):
            members = sample(rng)
            mode = round % 3
            runs = [lambda: False, lambda: True,
                    lambda: rng.randrange(2)][mode]
            data = encode(members, runs)
            view = RoaringView(data, width=width, **ANY)
            self.assertEqual(view.width, width)
            self.assertEqual(view.nbytes, len(data))
            self.assertEqual(view.cardinality(), len(members))
            keys = {0, 1, 0xFFFF, 0x10000, (1 << 32) - 1, top - 1, top}
            for m in rng.sample(sorted(members), min(len(members), 200)):
                keys.update((m, m - 1, m + 1, m ^ 0x10000, m ^ (1 << (width - 1))))
            keys.update(rng.randrange(1 << width) for _ in range(200))
            for key in keys:
                if 0 <= key <= top:
                    self.assertEqual(key in view, key in members, (round, key))
            self.assertEqual(view.intersection_count(view), len(members))
            imported = Set.from_roaring(data, width=width, **ANY)
            self.assertEqual(len(imported), view.cardinality())
            if previous is not None:
                other, other_view, other_set = previous
                want = len(members & other)
                self.assertEqual(view.intersection_count(other_view), want)
                self.assertEqual(other_view.intersection_count(view), want)
                self.assertEqual(imported.intersection_count(other_set), want)
            previous = (members, view, imported)

    def test_width_32(self):
        self.check(32, wire32, sample32, 45)

    def test_width_64(self):
        highs = [0, 1, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFE, 0xFFFFFFFF]

        def sample(rng):
            out = set()
            for _ in range(rng.randrange(4)):
                high = rng.choice(highs) << 32
                out.update(high | low for low in sample32(rng))
            return out
        self.check(64, wire64, sample, 24)

    def test_64_bit_bounds(self):
        edges = {0, (1 << 32) - 1, 1 << 32, (1 << 63) - 1, 1 << 63, (1 << 64) - 1}
        for runs in (False, True):
            view = RoaringView(wire64(edges, lambda: runs), width=64, **ANY)
            self.assertEqual(view.cardinality(), 6)
            for key in edges:
                self.assertIn(key, view)
                for near in (key - 1, key + 1, key ^ (1 << 32)):
                    if 0 <= near < 1 << 64 and near not in edges:
                        self.assertNotIn(near, view)
            for key in (-1, 1 << 64, 1 << 200):
                with self.assertRaises(ValueError):
                    key in view
        narrow = RoaringView(wire32({0, (1 << 32) - 1}), width=32, **ANY)
        self.assertIn((1 << 32) - 1, narrow)
        for key in (-1, 1 << 32, (1 << 64) - 1):
            with self.assertRaises(ValueError):
                key in narrow

    def test_empty(self):
        for width, data in ((32, wire32(())), (64, wire64(()))):
            view = RoaringView(data, width=width, max_members=0,
                               max_bytes=len(data))
            self.assertEqual(view.cardinality(), 0)
            self.assertNotIn(0, view)
            self.assertEqual(view.intersection_count(view), 0)


class Keys(unittest.TestCase):
    def test_keys_follow_set(self):
        class Index:
            def __init__(self, n):
                self.n = n

            def __index__(self):
                return self.n

        class Sub(int):
            pass

        members = {1, 7, 70000}
        for width, encode in ((32, wire32), (64, wire64)):
            data = encode(members)
            view = RoaringView(data, width=width, **ANY)
            same = Set.from_roaring(data, width=width, **ANY)
            self.assertIn(Index(7), view)
            self.assertNotIn(Index(8), view)
            self.assertIn(Sub(70000), view)
            for key in (True, False, 1.0, "1", None, b"\x01", (1,)):
                for candidate in (view, same):
                    with self.assertRaises(TypeError, msg=repr(key)):
                        key in candidate
            for key in (-1, 1 << width, Index(1 << width), Index(-1)):
                for candidate in (view, same):
                    with self.assertRaises(ValueError, msg=repr(key)):
                        key in candidate


class Refusals(unittest.TestCase):
    def test_only_bytes_are_retained(self):
        data = wire32({1, 2, 3})
        for other in (bytearray(data), memoryview(data), list(data), "x", None):
            with self.assertRaises(TypeError):
                RoaringView(other, width=32, **ANY)

    def test_arguments(self):
        data = wire32({1, 2, 3})
        with self.assertRaises(TypeError):
            RoaringView(data, 32, 3, len(data))
        with self.assertRaises(TypeError):
            RoaringView(data, width=32)
        for width in (0, 16, 33, 63, 128, 1 << 100, -32):
            with self.assertRaises(ValueError, msg=width):
                RoaringView(data, width=width, **ANY)
        for width in (True, 32.0, "32"):
            with self.assertRaises(TypeError, msg=width):
                RoaringView(data, width=width, **ANY)
        for name in ("max_members", "max_bytes"):
            with self.assertRaises(ValueError):
                RoaringView(data, width=32, **{**ANY, name: -1})
            with self.assertRaises(TypeError):
                RoaringView(data, width=32, **{**ANY, name: True})

    def test_limits(self):
        wide = wire64({1, 2, 1 << 40})
        for width, data, n in ((32, wire32({1, 2, 3}), 3), (64, wide, 3)):
            exact = dict(max_members=n, max_bytes=len(data))
            self.assertEqual(RoaringView(data, width=width, **exact).cardinality(), n)
            for limits in ({**exact, "max_members": n - 1},
                           {**exact, "max_bytes": len(data) - 1}):
                with self.assertRaises(OverflowError):
                    RoaringView(data, width=width, **limits)
        # A few bytes of runs describe 65,536 members without storing them.
        run = struct.pack("<IBHHHHH", 12347, 1, 0, 65535, 1, 0, 65535)
        view = RoaringView(run, width=32, max_members=65536, max_bytes=15)
        self.assertEqual(view.cardinality(), 65536)
        self.assertIn(65535, view)
        self.assertNotIn(65536, view)

    def test_damage(self):
        narrow = wire32({1, 2, 3, 70000, 70001, (1 << 32) - 1}, lambda: True)
        wide = wire64({1, 2, 1 << 32, (1 << 64) - 1})
        for width, data in ((32, narrow), (64, wide)):
            for cut in range(len(data)):
                if width == 64 and cut == 0:
                    continue  # No bytes at all is refused too, checked below.
                with self.assertRaises(ValueError, msg=cut):
                    RoaringView(data[:cut], width=width, **ANY)
            with self.assertRaises(ValueError):
                RoaringView(data + b"\0", width=width, **ANY)
            with self.assertRaises(ValueError):
                RoaringView(b"", width=width, **ANY)
            # A changed byte is refused exactly when the import refuses it,
            # and an accepted payload gives the import's answers.
            for at in range(len(data)):
                for flip in (1, 0x80, 0xFF):
                    bad = bytearray(data)
                    bad[at] ^= flip
                    bad = bytes(bad)
                    try:
                        want = Set.from_roaring(bad, width=width, **ANY)
                    except ValueError:
                        want = None
                    try:
                        view = RoaringView(bad, width=width, **ANY)
                    except ValueError:
                        view = None
                    self.assertEqual(view is None, want is None, (at, flip))
                    if view is not None:
                        self.assertEqual(view.cardinality(), len(want))
                        for key in want.first(50):
                            self.assertIn(key, view)
        with self.assertRaises(ValueError):
            RoaringView(narrow, width=64, **ANY)
        with self.assertRaises(ValueError):
            RoaringView(wide, width=32, **ANY)

    def test_widths_do_not_mix(self):
        a = RoaringView(wire32({1}), width=32, **ANY)
        b = RoaringView(wire64({1}), width=64, **ANY)
        with self.assertRaises(ValueError):
            a.intersection_count(b)
        with self.assertRaises(TypeError):
            a.intersection_count(Set([1], width=32))
        with self.assertRaises(TypeError):
            a.intersection_count(wire32({1}))


class Lifetime(unittest.TestCase):
    def test_view_keeps_the_bytes_without_copying(self):
        members = set(range(0, 200000, 3))
        data = wire32(members)
        before = sys.getrefcount(data)
        view = RoaringView(data, width=32, **ANY)
        self.assertEqual(sys.getrefcount(data), before + 1)
        again = RoaringView(data, width=32, **ANY)
        self.assertEqual(sys.getrefcount(data), before + 2)
        del again
        gc.collect()
        self.assertEqual(sys.getrefcount(data), before + 1)
        del data
        gc.collect()
        churn = [bytes([i % 251]) * 65536 for i in range(64)]
        self.assertEqual(view.cardinality(), len(members))
        for key in range(0, 200010, 7):
            self.assertEqual(key in view, key in members)
        self.assertEqual(len(churn), 64)

    def test_a_refused_payload_is_released(self):
        data = wire32({1, 2, 3}) + b"\0"
        before = sys.getrefcount(data)
        for _ in range(100):
            with self.assertRaises(ValueError):
                RoaringView(data, width=32, **ANY)
            with self.assertRaises(OverflowError):
                RoaringView(data, width=32, max_members=9, max_bytes=1)
        gc.collect()
        self.assertEqual(sys.getrefcount(data), before)

    def test_temporaries_and_threads(self):
        members = {1, 1 << 33, (1 << 64) - 1} | set(range(1 << 40, (1 << 40) + 9000))
        views = [RoaringView(wire64(members, lambda: i % 2), width=64, **ANY)
                 for i in range(4)]
        gc.collect()
        failures = []

        def work(view):
            for _ in range(200):
                if view.intersection_count(views[0]) != len(members):
                    failures.append("count")
                if (1 << 40) + 8999 not in view or (1 << 40) + 9000 in view:
                    failures.append("probe")

        threads = [threading.Thread(target=work, args=(v,)) for v in views]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(failures, [])

    def test_immutable_surface(self):
        view = RoaringView(wire32({5}), width=32, **ANY)
        with self.assertRaises(AttributeError):
            view.width = 64
        with self.assertRaises(AttributeError):
            view.extra = 1
        self.assertEqual(repr(view), "RoaringView(width=32, cardinality=1, nbytes=18)")


if __name__ == "__main__":
    unittest.main()
