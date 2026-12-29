"""Checks for Set.from_byte_chunks, which reads unsorted keys a piece at a time.

Expected values come from Python integers, sets and int.to_bytes in this file.
The pieces join into fixed-width big-endian keys in any order. A key may start
in one piece and end in a later one, and any piece may be empty. A count is the
number of keys before duplicates are dropped and has to be exact. Each piece is
an immutable bytes object and stays as it was given.

Errors follow the rest of the binding. A wrong type is TypeError. A bad key, a
total that is not whole keys and a wrong count are ValueError. A count no
machine can hold is OverflowError or MemoryError. What the iterable raises
passes through. A bad key and bytes past the count are refused as their piece
arrives, so the reader stops there. No case here reserves more than 13 MiB.

    python -m unittest discover -s bindings/python/tests -p "test_byte_chunks.py" -v
"""
import array
import collections
import enum
import gc
import itertools
import random
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from sultanset import Set

OUTSIDE = "below the declared length"
# 2**62 bytes cannot be reserved and wider counts do not fit a machine word.
TOO_LARGE = (OverflowError, MemoryError)

# One byte, a machine word, sixteen bytes, a partial top byte and the widest
# key. Keys of 10, 17 and 125 bytes take the sort that is not in place.
WIDTHS = (1, 7, 8, 9, 16, 31, 32, 33, 64, 65, 72, 80, 127, 128, 129, 136, 255, 256, 1000, 1024)
EDGES = (1 << 8, 1 << 16, 1 << 64, 1 << 128)


def size(width):
    return (width + 7) // 8


def pack(values, width):
    return b"".join(value.to_bytes(size(width), "big") for value in values)


def domains():
    """Each width in full, then clipped beside the same boundaries."""
    for width in WIDTHS:
        full = 1 << width
        yield dict(width=width), full
        lengths = {1, 2, 3, full - 1, full // 2 + 1}
        for edge in EDGES:
            lengths |= {edge - 1, edge, edge + 1}
        for length in sorted(lengths):
            if 0 < length < full:
                yield dict(width=width, length=length), length


def sample(rng, length, count=24):
    """Members near zero, near the end and beside each boundary, plus random ones."""
    keys = {0, length - 1, length // 2, length // 3}
    for edge in EDGES:
        keys |= {edge - 1, edge, edge + 1}
    keys |= {rng.randrange(length) for _ in range(count)}
    return sorted(k for k in keys if 0 <= k < length)


def split(rng, data, most):
    """Pieces of uneven size, some empty and some longer than a key."""
    pieces, at = [], 0
    while at < len(data):
        n = rng.choice((0, 1, 2, most - 1, most, most + 1, rng.randrange(3 * most + 1)))
        pieces.append(data[at:at + n])
        at += n
    return pieces


def cuts(rng, data, step):
    """The same bytes cut several ways. Each list joins back into data."""
    yield "whole", [data]
    yield "keys", [data[i:i + step] for i in range(0, len(data), step)]
    yield "bytes", [data[i:i + 1] for i in range(len(data))]
    # After a first piece of one byte, every later piece starts inside a key.
    yield "straddling", [data[:1]] + [data[i:i + step] for i in range(1, len(data), step)]
    yield "uneven", split(rng, data, step)
    yield "padded", [b""] + [p for piece in split(rng, data, 2 * step) for p in (piece, b"", b"")]


def every_cut(data):
    """All ways to cut data into nonempty pieces. An empty input is one empty piece."""
    for mask in range(1 << max(len(data) - 1, 0)):
        pieces, start = [], 0
        for at in range(1, len(data)):
            if mask >> (at - 1) & 1:
                pieces.append(data[start:at])
                start = at
        pieces.append(data[start:])
        yield mask, pieces


class Watched:
    """An iterator that records how many pieces were taken from it."""

    def __init__(self, pieces):
        self.pieces = iter(pieces)
        self.pulled = 0

    def __iter__(self):
        return self

    def __next__(self):
        piece = next(self.pieces)
        self.pulled += 1
        return piece


class Runaway(Exception):
    """Raised when a reader goes on long after its count was passed."""


def endless(piece):
    for _ in range(10_000):
        yield piece
    raise Runaway


class Counted:
    """Records how often the integer protocol is used."""

    def __init__(self, value):
        self.value = value
        self.calls = 0

    def __index__(self):
        self.calls += 1
        return self.value


class Tagged(int):
    pass


class Color(enum.IntEnum):
    RED = 3


class Unsized:
    """An iterable without a length."""

    def __init__(self, pieces):
        self.pieces = pieces

    def __iter__(self):
        return iter(self.pieces)


class Interrupting(Unsized):
    """Asking for the size is an error the import must never trigger."""

    asked = 0

    def __len__(self):
        type(self).asked += 1
        raise KeyboardInterrupt

    def __length_hint__(self):
        type(self).asked += 1
        raise KeyboardInterrupt


class InterruptingList(list):
    asked = 0

    def __len__(self):
        type(self).asked += 1
        raise KeyboardInterrupt


class Lying(Unsized):
    def __len__(self):
        return sys.maxsize


class Pieces(unittest.TestCase):
    def test_every_cut_gives_the_sorted_distinct_keys(self):
        rng = random.Random(17_001)
        checked = 0
        for domain, length in domains():
            width = domain["width"]
            expected = sample(rng, length)
            keys = expected + expected[::3]
            rng.shuffle(keys)
            data = pack(keys, width)
            wire = pack(expected, width)
            same = Set(keys, **domain)
            for name, pieces in cuts(rng, data, size(width)):
                self.assertEqual(b"".join(pieces), data)
                for count in ({}, dict(count=None), dict(count=len(keys))):
                    with self.subTest(domain=domain, cut=name, **count):
                        s = Set.from_byte_chunks(iter(pieces), **domain, **count)
                        self.assertEqual(s.to_sorted_bytes(limit=len(expected)), wire)
                        self.assertEqual(s.cardinality(), len(expected))
                        self.assertEqual(s.width, width)
                        self.assertEqual(s.length, length)
                        self.assertEqual(s, same)
                        checked += 1
        self.assertGreater(checked, 2_000)

    def exhaust(self, domain, pool, most):
        width, length = domain["width"], domain["length"]
        checked = 0
        for n in range(most + 1):
            for keys in itertools.product(pool, repeat=n):
                data = pack(keys, width)
                model = sorted(set(keys))
                for mask, pieces in every_cut(data):
                    count = dict(count=n) if (mask + n) % 2 else {}
                    s = Set.from_byte_chunks(pieces, **domain, **count)
                    self.assertEqual(list(s), model, (keys, mask))
                    checked += 1
                # The last cut is one byte a piece. Add an empty piece around each.
                spaced = [p for piece in pieces for p in (b"", piece)] + [b""]
                s = Set.from_byte_chunks(spaced, **domain, count=n)
                self.assertEqual(list(s), model, keys)
                if length <= 8:
                    self.assertEqual([k in s for k in range(length)], [k in model for k in range(length)], keys)
                for wrong in {n + 1, n - 1, len(model) - 1, 2 * n + 1} - {n, -1, -2}:
                    with self.assertRaises(ValueError, msg=(keys, wrong)):
                        Set.from_byte_chunks(pieces, **domain, count=wrong)
        return checked

    def test_every_sequence_and_cut_in_small_domains(self):
        # One byte a key: every order of up to four keys out of five.
        self.assertGreater(self.exhaust(dict(width=3, length=5), range(5), 4), 4_000)
        # Two bytes a key. 255, 256 and 299 differ in the byte a cut separates.
        self.assertGreater(self.exhaust(dict(width=9, length=300), (0, 1, 255, 256, 299), 3), 4_000)

    def test_any_iterable_of_bytes_is_read_in_order(self):
        rng = random.Random(17_002)
        width = 72
        keys = [rng.getrandbits(width) for _ in range(12)]
        keys += keys[:3]
        expected = sorted(set(keys))
        data = pack(keys, width)
        # Seven bytes a piece against nine a key, so most pieces straddle two.
        pieces = [data[i:i + 7] for i in range(0, len(data), 7)]
        self.assertEqual(len(set(pieces)), len(pieces))
        whole = [data[i:i + 9] for i in range(0, len(data), 9)]

        def sources():
            yield "list", pieces
            yield "tuple", tuple(pieces)
            yield "generator", (p for p in pieces)
            yield "fresh objects", (bytes(bytearray(p)) for p in pieces)
            yield "iterator", iter(pieces)
            yield "reversed", reversed(pieces[::-1])
            yield "deque", collections.deque(pieces)
            yield "dict", dict.fromkeys(pieces)
            yield "dict keys", dict.fromkeys(pieces).keys()
            yield "chain", itertools.chain(pieces[:4], (), pieces[4:])
            yield "map", map(bytes, pieces)
            yield "unsized", Unsized(pieces)
            yield "interrupting", Interrupting(pieces)
            yield "interrupting list", InterruptingList(pieces)
            yield "lying", Lying(pieces)
            yield "watched", Watched(pieces)
            # A set gives its own order, which only whole keys survive.
            yield "set", set(whole)
            yield "frozenset", frozenset(whole)

        for count in ({}, dict(count=len(keys))):
            for name, source in sources():
                # A set holds each distinct key once.
                given = dict(count=len(expected)) if count and "set" in name else count
                with self.subTest(source=name, **given):
                    s = Set.from_byte_chunks(source, width=width, **given)
                    self.assertEqual(list(s), expected)
        self.assertEqual(Interrupting.asked, 0)
        self.assertEqual(InterruptingList.asked, 0)

    def test_empty_pieces_add_nothing(self):
        empties = (
            lambda: [], lambda: (), lambda: iter(()), lambda: [b""], lambda: [b""] * 5,
            lambda: {b""}, lambda: (b"" for _ in range(3)), lambda: [bytes(), b"", bytes(bytearray())],
            lambda: itertools.repeat(b"", 100_000),
        )
        for domain in (dict(width=1), dict(width=8), dict(width=1024), dict(width=9, length=300),
                       dict(width=8, length=0), dict(width=1, length=0)):
            nothing = Set(**domain)
            for index, source in enumerate(empties):
                for count in ({}, dict(count=None), dict(count=0)):
                    with self.subTest(domain=domain, source=index, **count):
                        s = Set.from_byte_chunks(source(), **domain, **count)
                        self.assertEqual(s.cardinality(), 0)
                        self.assertFalse(s)
                        self.assertEqual(list(s), [])
                        self.assertEqual(s, nothing)
                        self.assertEqual(s.length, nothing.length)
                for wrong in (1, 2, 100_000):
                    with self.subTest(domain=domain, source=index, count=wrong), self.assertRaises(ValueError):
                        Set.from_byte_chunks(source(), **domain, count=wrong)
        key = pack([258], 16)
        runs = itertools.chain([b""] * 3, [key[:1]], itertools.repeat(b"", 100_000), [key[1:]], [b""] * 3)
        self.assertEqual(list(Set.from_byte_chunks(runs, width=16, count=1)), [258])

    def test_one_object_may_arrive_many_times(self):
        chunk = pack([7, 3, 7], 1024)
        for n in (1, 2, 1_000):
            for source in ([chunk] * n, itertools.repeat(chunk, n)):
                s = Set.from_byte_chunks(source, width=1024, count=3 * n)
                self.assertEqual(list(s), [3, 7], n)
        # Python shares one object for the empty piece and for each single byte.
        single = [bytes([b]) for b in (9, 9, 0, 9, 0)]
        self.assertEqual(list(Set.from_byte_chunks(single, width=8, count=5)), [0, 9])
        self.assertEqual(list(Set.from_byte_chunks(single, width=40, count=1)), [0x0909000900])

    def test_every_order_of_arrival(self):
        rng = random.Random(17_003)
        for width in (8, 9, 64, 80, 136, 1000, 1024):
            top = 1 << width
            ordered = sorted({rng.randrange(top) for _ in range(200)} | {0, top - 1})
            orders = {
                "ascending": ordered,
                "descending": ordered[::-1],
                "equal": [ordered[5]] * 50,
                "ascending with one repeat": ordered + ordered[-1:],
                "ascending then the least": ordered + ordered[:1],
                "two alternating": [top - 1, 0] * 30,
                "each twice": [k for k in ordered for _ in range(2)],
            }
            for name, keys in orders.items():
                data = pack(keys, width)
                model = pack(sorted(set(keys)), width)
                for count in ({}, dict(count=len(keys))):
                    with self.subTest(width=width, order=name, **count):
                        s = Set.from_byte_chunks(split(rng, data, size(width)), width=width, **count)
                        self.assertEqual(s.to_sorted_bytes(limit=len(keys)), model)

    def test_the_pieces_are_left_as_given(self):
        rng = random.Random(17_004)
        for width in (8, 64, 136, 1024):
            # Out of order, so the import has to sort a buffer of its own.
            keys = [rng.getrandbits(width) for _ in range(200)]
            data = pack(keys, width)
            model = sorted(set(keys))
            for name, pieces in cuts(rng, data, size(width)):
                kept = [bytes(bytearray(p)) for p in pieces]
                s = Set.from_byte_chunks(pieces, width=width, count=len(keys))
                self.assertEqual(pieces, kept, (width, name))
                self.assertEqual(list(s), model, (width, name))
            self.assertEqual(data, pack(keys, width))
            del pieces, kept, data
            gc.collect()
            self.assertEqual(list(s), model, width)
        self.assertEqual([bytes([b])[0] for b in range(256)], list(range(256)))
        self.assertEqual(bytes(), b"")

    def test_snapshots_and_layouts_match_the_one_piece_import(self):
        rng = random.Random(17_005)
        cases = (
            (dict(width=8), lambda: rng.randrange(256)),
            (dict(width=64), lambda: rng.getrandbits(64)),
            (dict(width=136), lambda: rng.getrandbits(136)),
            (dict(width=1024), lambda: rng.getrandbits(1024)),
            (dict(width=1024), lambda: rng.randrange(600)),
            (dict(width=13, length=5_000), lambda: rng.randrange(5_000)),
            (dict(width=64, length=(1 << 63) + 5), lambda: rng.randrange(0, 4_000, 4)),
        )
        with tempfile.TemporaryDirectory() as tmp:
            for index, (domain, draw) in enumerate(cases):
                keys = [draw() for _ in range(400)]
                data = pack(keys, domain["width"])
                whole = Set.from_bytes(data, **domain)
                cut = Set.from_byte_chunks(split(rng, data, 5), **domain, count=len(keys))
                self.assertEqual(cut, whole, index)
                self.assertEqual(cut.layout, whole.layout, index)
                first, second = Path(tmp) / f"{index}-whole", Path(tmp) / f"{index}-cut"
                whole.save(first)
                cut.save(second)
                self.assertEqual(second.read_bytes(), first.read_bytes(), index)

    def test_input_larger_than_a_first_reservation(self):
        # 65,536 keys of 128 bytes are 8 MiB, sent as one shared piece of 64 keys.
        chunk = pack([7] * 64, 1024)
        for count in ({}, dict(count=65_536)):
            s = Set.from_byte_chunks(itertools.repeat(chunk, 1_024), width=1024, **count)
            self.assertEqual(list(s), [7])
        # Many small pieces, with and without the count that sizes the buffer.
        for count in ({}, dict(count=200_000)):
            s = Set.from_byte_chunks((bytes([i % 251]) for i in range(200_000)), width=8, **count)
            self.assertEqual(list(s), list(range(251)))
        rng = random.Random(17_006)
        keys = [rng.getrandbits(64) for _ in range(100_000)]
        s = Set.from_byte_chunks(iter(split(rng, pack(keys, 64), 4_096)), width=64)
        self.assertEqual(s.to_sorted_bytes(limit=len(keys)), pack(sorted(set(keys)), 64))

    def test_one_import_may_run_inside_another(self):
        key = pack([9], 16)

        def outer():
            yield key[:1]
            inner = Set.from_byte_chunks(iter([b"\x00", b"\x04\x00", b"\x02"]), width=16, count=2)
            self.assertEqual(list(inner), [2, 4])
            yield key[1:] + inner.to_sorted_bytes(limit=2)
            with self.assertRaises(ValueError):
                Set.from_byte_chunks([b"\x00"], width=16)
            yield key

        self.assertEqual(list(Set.from_byte_chunks(outer(), width=16, count=4)), [2, 4, 9])

    def test_imports_on_several_threads_stay_apart(self):
        def build(seed):
            rng = random.Random(seed)
            keys = [rng.getrandbits(200) for _ in range(2_000)]
            pieces = split(rng, pack(keys, 200), 25)
            s = Set.from_byte_chunks((p for p in pieces), width=200, count=len(keys))
            return s.to_sorted_bytes(limit=len(keys)) == pack(sorted(set(keys)), 200)

        with ThreadPoolExecutor(4) as pool:
            self.assertEqual(list(pool.map(build, range(16))), [True] * 16)


class Counts(unittest.TestCase):
    def test_the_count_is_keys_before_duplicates_are_dropped(self):
        keys = [5, 1, 5, 5, 0, 1]
        for width in (8, 9, 64, 136, 1024):
            step = size(width)
            data = pack(keys, width)
            pieces = [data[:1], data[1:step + 1], b"", data[step + 1:]]
            self.assertEqual(list(Set.from_byte_chunks(pieces, width=width, count=6)), [0, 1, 5])
            # Neither the distinct keys, the pieces, the bytes nor a bound.
            for wrong in {0, 3, 4, 5, 7, 12, len(data), len(data) + 1, 100_000} - {6}:
                with self.subTest(width=width, count=wrong), self.assertRaises(ValueError):
                    Set.from_byte_chunks(pieces, width=width, count=wrong)

    def test_a_count_may_exceed_the_domain(self):
        # Three hundred keys where only two exist, and five where the length is two.
        bits = [i % 2 for i in range(300)]
        s = Set.from_byte_chunks([bytes(bits[:7]), bytes(bits[7:])], width=1, count=300)
        self.assertEqual(list(s), [0, 1])
        s = Set.from_byte_chunks([pack([0, 1, 0, 1, 0], 64)], width=64, length=2, count=5)
        self.assertEqual(list(s), [0, 1])
        s = Set.from_byte_chunks(itertools.repeat(b"\x00", 1_000), width=8, length=1, count=1_000)
        self.assertEqual(list(s), [0])

    def test_a_wrong_count_is_refused_for_every_cut(self):
        rng = random.Random(17_007)
        for width in (1, 8, 9, 64, 65, 136, 1024):
            for n in (0, 1, 2, 7):
                keys = [rng.getrandbits(width) for _ in range(n)]
                data = pack(keys, width)
                for name, pieces in cuts(rng, data, size(width)):
                    self.assertEqual(list(Set.from_byte_chunks(pieces, width=width, count=n)), sorted(set(keys)))
                    for wrong in {0, n - 1, n + 1, 2 * n + 1, n * size(width) + 1} - {n, -1}:
                        with self.subTest(width=width, cut=name, n=n, count=wrong):
                            with self.assertRaises(ValueError):
                                Set.from_byte_chunks(pieces, width=width, count=wrong)

    def test_a_total_that_is_not_whole_keys(self):
        rng = random.Random(17_008)
        for width in (9, 16, 64, 72, 136, 1024):
            step = size(width)
            data = pack([3, 1, 2], width)
            ragged = (data[:-1], data + b"\x00", data[:1], data[:step - 1], data[:step + 1],
                      data[:2 * step - 1], b"\x00" + data)
            for index, wire in enumerate(ragged):
                self.assertTrue(len(wire) % step)
                for name, pieces in cuts(rng, wire, step):
                    for count in ({}, dict(count=len(wire) // step), dict(count=len(wire) // step + 1)):
                        with self.subTest(width=width, wire=index, cut=name, **count):
                            with self.assertRaises(ValueError):
                                Set.from_byte_chunks(pieces, width=width, **count)

    def test_keys_past_the_count_stop_the_reader(self):
        for width in (8, 9, 64, 1024):
            key = pack([1], width)
            cases = (
                ("the next piece", [key, key], key, 2),
                ("after empty pieces", [key, b"", key, b"", b""], key, 2),
                ("one byte", [key, key, b""], key[:1], 2),
                ("inside a piece", [key, key[:1]], key[1:] + key, 2),
                ("the first piece", [], key * 3, 2),
                ("a large piece", [key], key * 5_000, 4_000),
                ("no keys expected", [], key, 0),
                ("no keys after empty pieces", [b"", b""], key[:1], 0),
            )
            for name, before, over, count in cases:
                with self.subTest(width=width, case=name):
                    source = Watched(itertools.chain(before, [over], endless(key)))
                    with self.assertRaises(ValueError):
                        Set.from_byte_chunks(source, width=width, count=count)
                    self.assertEqual(source.pulled, len(before) + 1)

    def test_counts_that_are_not_counts(self):
        key = pack([1], 16)
        for bad in (True, False, 1.0, "1", b"\x01", [1], (1,), 1 + 0j, float("nan"), object()):
            source = Watched([key])
            with self.subTest(count=bad), self.assertRaises(TypeError):
                Set.from_byte_chunks(source, width=16, count=bad)
            self.assertEqual(source.pulled, 0, bad)
        for bad in (-1, -2, -(1 << 63), -(1 << 64), -(1 << 200), Counted(-1), Tagged(-1)):
            source = Watched([key])
            with self.subTest(count=bad), self.assertRaises(ValueError):
                Set.from_byte_chunks(source, width=16, count=bad)
            self.assertEqual(source.pulled, 0, bad)
        for good in (Counted(1), Tagged(1)):
            self.assertEqual(list(Set.from_byte_chunks([key], width=16, count=good)), [1])
        self.assertEqual(list(Set.from_byte_chunks([key] * 3, width=16, count=Color.RED)), [1])
        for call in (
            lambda: Set.from_byte_chunks([key], 16),
            lambda: Set.from_byte_chunks([key], 16, 1),
            lambda: Set.from_byte_chunks([key], count=1),
            lambda: Set.from_byte_chunks(width=16, count=0),
            lambda: Set.from_byte_chunks([key], width=16, limit=1),
            lambda: Set.from_byte_chunks(),
        ):
            with self.assertRaises(TypeError):
                call()

    def test_counts_no_machine_can_hold(self):
        for width in (1, 8, 9, 64, 1024):
            key = pack([1], width)
            counts = (1 << 62, sys.maxsize, sys.maxsize + 1, (1 << 64) - 1, 1 << 64, (1 << 64) + 1, 1 << 200, 1 << 5_000)
            for count in counts:
                for given in (0, 1, 3):
                    with self.subTest(width=width, count=count, given=given), self.assertRaises(TOO_LARGE):
                        Set.from_byte_chunks([key] * given, width=width, count=count)

    def test_a_byte_total_that_wraps_a_machine_word(self):
        # Reduced to 64 bits, each product equals the bytes supplied and would
        # pass for an exact count.
        for width in (16, 32, 64, 128, 256, 512, 1024):
            key = pack([1], width)
            wrap = (1 << 64) // size(width)
            for given in (0, 1, 3):
                for turns in (1, 2, 3):
                    count = turns * wrap + given
                    with self.subTest(width=width, given=given, count=count), self.assertRaises(TOO_LARGE):
                        Set.from_byte_chunks([key] * given, width=width, count=count)


class Refusals(unittest.TestCase):
    def test_keys_outside_the_domain(self):
        rng = random.Random(17_009)
        checked = 0
        for domain, length in domains():
            width = domain["width"]
            full, top = 1 << width, 1 << 8 * size(width)
            good = sample(rng, length, count=3)[:6]
            # At or past the length, then set bits above the width.
            over = [(k, OUTSIDE) for k in sorted({length, length + 1, (length + full) // 2, full - 1}) if length <= k < full]
            over += [(k, "") for k in sorted({full, full + 1, top - 1}) if full <= k < top]
            for bad, message in over:
                for keys in ([bad], good + [bad], [bad] + good, good + [bad] + good):
                    data = pack(keys, width)
                    for name, pieces in cuts(rng, data, size(width)):
                        # One byte a piece only where the bad key stands alone.
                        if name in ("keys", "padded") or (name == "bytes" and len(keys) > 1):
                            continue
                        count = dict(count=len(keys)) if checked % 2 else {}
                        with self.subTest(domain=domain, bad=bad, cut=name, **count):
                            with self.assertRaisesRegex(ValueError, message):
                                Set.from_byte_chunks(pieces, **domain, **count)
                        checked += 1
        self.assertGreater(checked, 4_000)

    def test_a_bad_key_stops_the_reader(self):
        # A key is checked as its last byte arrives. No later piece is taken.
        rng = random.Random(17_010)
        for domain in (dict(width=8, length=200), dict(width=9), dict(width=64, length=1 << 40),
                       dict(width=136, length=(1 << 135) + 1), dict(width=1024, length=5)):
            width = domain["width"]
            step = size(width)
            good, bad = pack([1], width), pack([domain.get("length", 1 << width)], width)
            for before in (0, 1, 3):
                data = good * before + bad + good * 2
                end = (before + 1) * step
                for name, pieces in cuts(rng, data, step):
                    taken, held = 0, 0
                    while held < end:
                        held += len(pieces[taken])
                        taken += 1
                    for count in ({}, dict(count=before + 3)):
                        with self.subTest(domain=domain, before=before, cut=name, **count):
                            source = Watched(itertools.chain(pieces, endless(good)))
                            with self.assertRaises(ValueError):
                                Set.from_byte_chunks(source, **domain, **count)
                            self.assertEqual(source.pulled, taken)

    def test_an_empty_domain_has_no_keys(self):
        for domain in (dict(width=8, length=0), dict(width=1, length=0), dict(width=1024, length=0)):
            key = pack([0], domain["width"])
            for pieces in ([key], [b"", key], [key[:1], key[1:]], [key, key]):
                for count in ({}, dict(count=len(b"".join(pieces)) // len(key))):
                    with self.subTest(domain=domain, pieces=len(pieces), **count):
                        with self.assertRaisesRegex(ValueError, OUTSIDE):
                            Set.from_byte_chunks(pieces, **domain, **count)

    def test_pieces_that_are_not_bytes(self):
        key = pack([258], 16)
        bads = (
            bytearray(key), memoryview(key), memoryview(bytearray(key)), array.array("B", key),
            "ab", "", 1, 258, None, True, 1.5, [1, 2], (1, 2), [key], (key,), object(), Set([1], width=16),
        )
        for bad in bads:
            for before, after in (([], []), ([key], []), ([], [key]), ([key, b""], [key]), ([key[:1]], [key[1:]])):
                for count in ({}, dict(count=len(before) + len(after)), dict(count=40)):
                    with self.subTest(bad=type(bad).__name__, before=len(before), **count):
                        source = iter(before + [bad] + after)
                        with self.assertRaises(TypeError):
                            Set.from_byte_chunks(source, width=16, **count)
                        # Nothing past the bad piece was taken.
                        self.assertEqual(list(source), after)

    def test_the_first_bad_piece_decides_the_error(self):
        key = pack([258], 16)
        outside = pack([300], 16)
        cases = (
            # A complete invalid key fails before another piece is requested.
            ([outside, 5], dict(width=16, length=300), ValueError),
            ([outside[:1], outside[1:], 5], dict(width=16, length=300), ValueError),
            ([outside[:1], 5, outside[1:]], dict(width=16, length=300), TypeError),
            # Too many keys, then a piece of the wrong type.
            ([key, key, "x"], dict(width=16, count=1), ValueError),
            ([key, "x", key], dict(width=16, count=1), TypeError),
            (["x", key, key], dict(width=16, count=1), TypeError),
            ([key, key[:1], None], dict(width=16, count=1), ValueError),
            ([key, b"", None, key], dict(width=16, count=1), TypeError),
            # A piece of the wrong type, then a total that is not whole keys.
            ([key[:1], 5, key], dict(width=16), TypeError),
            ([key[:1], 5, key], dict(width=16, count=1), TypeError),
        )
        for index, (pieces, arguments, error) in enumerate(cases):
            with self.subTest(case=index), self.assertRaises(error):
                Set.from_byte_chunks(pieces, **arguments)

    def test_one_buffer_is_not_a_list_of_pieces(self):
        # Read item by item, a buffer is integers and an empty one is no keys.
        wholes = (b"\x00\x01", bytearray(b"\x00\x01"), memoryview(b"\x00\x01"), "ab",
                  b"", bytearray(), memoryview(b""), "", array.array("B", b"\x00\x01"))
        for whole in wholes:
            for count in ({}, dict(count=0), dict(count=1), dict(count=2)):
                with self.subTest(whole=whole, **count), self.assertRaises(TypeError):
                    Set.from_byte_chunks(whole, width=16, **count)
        for other in (5, None, 1.5, object(), True, Set([1], width=16), range(3), [0, 1]):
            with self.subTest(other=other), self.assertRaises(TypeError):
                Set.from_byte_chunks(other, width=16)

    def test_the_domain_is_checked_as_the_constructor_checks_it(self):
        bads = (
            dict(width=0), dict(width=1025), dict(width=-1), dict(width=1 << 70), dict(width=True),
            dict(width="8"), dict(width=None), dict(width=8.0), dict(width=8, length=257),
            dict(width=8, length=-1), dict(width=8, length=True), dict(width=8, length="5"),
            dict(width=8, length=2.0), dict(width=1024, length=(1 << 1024) + 1),
        )
        for bad in bads:
            with self.assertRaises((TypeError, ValueError, OverflowError)) as plain:
                Set(**bad)
            for count in ({}, dict(count=1)):
                source = Watched([b"\x01"])
                with self.subTest(**bad, **count), self.assertRaises(type(plain.exception)):
                    Set.from_byte_chunks(source, **bad, **count)
                # No piece is read for a domain that does not exist.
                self.assertEqual(source.pulled, 0, bad)
        self.assertEqual(Set.from_byte_chunks([b"\x05"], width=8, length=None), Set([5], width=8))
        self.assertEqual(Set.from_byte_chunks([b"\x05"], width=8, length=256), Set([5], width=8))
        self.assertEqual(Set.from_byte_chunks([b"\x05"], width=Counted(8), length=Counted(6)), Set([5], width=8, length=6))

    def test_errors_from_the_iterable_pass_through(self):
        key = pack([258], 16)

        def failing(pieces, error):
            yield from pieces
            raise error

        for kind in (RuntimeError, KeyboardInterrupt, ZeroDivisionError, MemoryError, Runaway):
            # Before any piece, inside a key, between keys and after an empty piece.
            for before in ([], [key[:1]], [key, key], [key, b""], [b""]):
                # Five keys never arrive, and the error is still the iterable's.
                for count in ({}, dict(count=5)):
                    error = kind("stop")
                    with self.subTest(kind=kind.__name__, before=len(before), **count):
                        with self.assertRaises(kind) as caught:
                            Set.from_byte_chunks(failing(before, error), width=16, **count)
                        self.assertIs(caught.exception, error)

        class Unopened:
            def __iter__(self):
                raise ZeroDivisionError

        class NoIterator:
            def __iter__(self):
                return 5

        class Stuck:
            def __iter__(self):
                return self

            def __next__(self):
                raise LookupError

        for source, error in ((Unopened(), ZeroDivisionError), (NoIterator(), TypeError), (Stuck(), LookupError)):
            for count in ({}, dict(count=0), dict(count=1)):
                with self.subTest(source=type(source).__name__, **count), self.assertRaises(error):
                    Set.from_byte_chunks(source, width=16, **count)
        # A failed import leaves nothing behind for the next one.
        self.assertEqual(list(Set.from_byte_chunks([key[:1], key[1:]], width=16, count=1)), [258])

    def test_a_bytes_subclass_is_read_by_its_contents(self):
        class Plain(bytes):
            pass

        class Liar(bytes):
            def __len__(self):
                return 1

            def __iter__(self):
                return iter(b"\xff")

            def __bytes__(self):
                return b"\xff\xff"

            def __getitem__(self, index):
                return 0xFF

            def __buffer__(self, flags):
                return memoryview(bytearray(b"\xff\xff\xff\xff"))

            def __eq__(self, other):
                return False

            __hash__ = None

        for kind in (Plain, Liar):
            cases = (([kind(b"\x01\x02")], [258]), ([b"\x00", kind(b"\x07\x01\x02"), b""], [7, 258]))
            for pieces, expected in cases:
                for count in ({}, dict(count=len(expected))):
                    with self.subTest(kind=kind.__name__, **count):
                        s = Set.from_byte_chunks(pieces, width=16, **count)
                        self.assertEqual(list(s), expected)


if __name__ == "__main__":
    unittest.main()
