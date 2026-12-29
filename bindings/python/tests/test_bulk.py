"""M8 checks for integer input, integer lookups and subset comparisons.

Expected values come from Python integers, sets and int.to_bytes in this file.
Only contains_integers is new in M8. Every other case states behavior the M7
build already had, so this file also passes against that build with the new
method's cases skipped. That is the evidence that the faster paths kept the
old answers, errors and error order.

    python -m unittest discover -s bindings/python/tests -p "test_bulk.py" -v
"""
import array
import collections
import enum
import random
import sys
import unittest
from concurrent.futures import ThreadPoolExecutor

from sultanset import ImportRefused, Set

BULK = hasattr(Set, "contains_integers")
OUTSIDE = "below the declared length"
# Python 3.13 words this itself. Earlier versions get the binding's message.
NEGATIVE = "negative"

# Both sides of every conversion boundary: one byte, a machine word, sixteen
# bytes, a partial top byte and the widest key.
WIDTHS = (1, 7, 8, 9, 31, 32, 33, 63, 64, 65, 72, 120, 127, 128, 129, 136, 255, 256, 1000, 1024)
EDGES = (1 << 8, 1 << 16, 1 << 32, 1 << 63, 1 << 64, 1 << 127, 1 << 128, 1 << 136, 1 << 1000)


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


def sample(rng, length, count=40):
    """Members near zero, near the end and beside each boundary, plus random ones."""
    keys = {0, length - 1, length // 2, length // 3}
    for edge in EDGES:
        keys |= {edge - 2, edge - 1, edge, edge + 1}
    keys |= {rng.randrange(length) for _ in range(count)}
    keys |= {rng.randrange(min(length, 1000)) for _ in range(count // 2)}
    return sorted(k for k in keys if 0 <= k < length)


def outside(domain, length):
    """Integers that are not keys: the endpoint, wider values and negatives."""
    width = domain["width"]
    stride = (width + 7) // 8
    over = {length, length + 1, 1 << width, (1 << width) + 1, (1 << 8 * stride) - 1, 1 << 8 * stride}
    over |= {1 << 64, 1 << 128, (1 << 128) + 5, 1 << 1024, 1 << 1025, 1 << 3000}
    return sorted(k for k in over if k >= length), [-1, -2, -(1 << 63), -(1 << 64), -(1 << 128), -(1 << 200)]


def pack(values, width):
    size = (width + 7) // 8
    return b"".join(value.to_bytes(size, "big") for value in values)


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

    def __init__(self, keys):
        self.keys = keys

    def __iter__(self):
        return iter(self.keys)


class Interrupting(Unsized):
    """Asking for the size is an error the constructor must never trigger."""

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


class IntegerInput(unittest.TestCase):
    def test_every_source_gives_the_sorted_distinct_keys(self):
        rng = random.Random(8_005)
        checked = 0
        for domain, length in domains():
            expected = sample(rng, length)
            keys = expected + expected[::3]
            rng.shuffle(keys)
            wire = pack(expected, domain["width"])
            sources = {
                "list": keys,
                "tuple": tuple(keys),
                "generator": (k for k in keys),
                "set": set(keys),
                "frozenset": frozenset(keys),
                "dict": dict.fromkeys(keys),
                "iterator": iter(keys),
                "reversed": reversed(keys),
                "deque": collections.deque(keys),
                "unsized": Unsized(keys),
                "subclass": [Tagged(k) for k in keys],
                "index": [Counted(k) for k in keys],
            }
            if length <= 1 << 64:
                sources["array"] = array.array("Q", keys)
            for name, source in sources.items():
                with self.subTest(domain=domain, source=name):
                    s = Set(source, **domain)
                    self.assertEqual(s.to_sorted_bytes(limit=len(expected)), wire)
                    self.assertEqual(s.cardinality(), len(expected))
                    checked += 1
            self.assertEqual(list(Set(keys, **domain)), expected, domain)
        self.assertGreater(checked, 2_000)

    def test_a_range_needs_no_list(self):
        self.assertEqual(list(Set(range(5, 2_000, 7), width=11)), list(range(5, 2_000, 7)))
        self.assertEqual(Set(range(10**6), width=1024).cardinality(), 10**6)
        top = 1 << 200
        self.assertEqual(list(Set(range(top - 3, top), width=200)), [top - 3, top - 2, top - 1])

    def test_first_integer_outside_the_domain_is_named(self):
        rng = random.Random(8_006)
        for domain, length in domains():
            good = sample(rng, length, count=6)
            over, negative = outside(domain, length)
            for bad, message in [(k, OUTSIDE) for k in over] + [(k, NEGATIVE) for k in negative]:
                for keys in ([bad], good + [bad], [bad] + good, good + [bad] + good):
                    with self.subTest(domain=domain, bad=bad, at=keys.index(bad)):
                        with self.assertRaisesRegex(ValueError, message):
                            Set(keys, **domain)
                        with self.assertRaisesRegex(ValueError, message):
                            Set(iter(keys), **domain)

    def test_keys_that_are_not_integers(self):
        for domain in (dict(width=8), dict(width=64), dict(width=100), dict(width=1024), dict(width=72, length=5)):
            for bad in (True, False, 1.0, "1", b"\x01", None, (1,), 1 + 0j, [1], float("nan")):
                for keys in ([bad], [1, 2, bad], [bad, 1, 2], [1, bad, 2]):
                    with self.subTest(domain=domain, bad=bad), self.assertRaises(TypeError):
                        Set(keys, **domain)
        with self.assertRaises(TypeError):
            Set(5, width=8)
        for encoded in (b"ab", bytearray(b"ab"), memoryview(b"ab"), "ab", b"", ""):
            with self.subTest(encoded=encoded), self.assertRaisesRegex(TypeError, "from_sorted_bytes"):
                Set(encoded, width=16)

    def test_the_first_bad_key_decides_the_error(self):
        for domain, far in ((dict(width=8), 256), (dict(width=64), 1 << 64), (dict(width=200), 1 << 200)):
            cases = [
                ([far, "x"], ValueError),
                (["x", far], TypeError),
                ([-1, True], ValueError),
                ([True, -1], TypeError),
                ([1, 2, far, None, -1], ValueError),
                ([1, 2, None, far, -1], TypeError),
            ]
            for keys, error in cases:
                with self.subTest(domain=domain, keys=keys), self.assertRaises(error):
                    Set(keys, **domain)

    def test_input_is_read_only_up_to_the_bad_key(self):
        for domain in (dict(width=8), dict(width=1024)):
            for bad, error in ((-1, ValueError), (1 << 1024, ValueError), ("x", TypeError)):
                source = iter([1, 2, bad, 3, 4])
                with self.assertRaises(error):
                    Set(source, **domain)
                self.assertEqual(list(source), [3, 4], (domain, bad))

    def test_errors_from_the_iterable_pass_through(self):
        def failing(error):
            yield 1
            raise error

        for error in (RuntimeError("stop"), KeyboardInterrupt(), ZeroDivisionError()):
            with self.assertRaises(type(error)):
                Set(failing(error), width=8)

        class Broken:
            def __index__(self):
                raise ZeroDivisionError

        class Wrong:
            def __index__(self):
                return "7"

        for width in (8, 1024):
            with self.assertRaises(ZeroDivisionError):
                Set([1, Broken()], width=width)
            with self.assertRaises(TypeError):
                Set([1, Wrong()], width=width)
            with self.assertRaisesRegex(ValueError, NEGATIVE):
                Set([1, Counted(-1)], width=width)

    def test_the_integer_protocol_runs_once_per_key(self):
        for domain, length in domains():
            values = sorted({0, length // 2, length - 1})
            keys = [Counted(v) for v in values]
            s = Set(keys, **domain)
            self.assertEqual(list(s), values, domain)
            self.assertEqual([k.calls for k in keys], [1] * len(keys), domain)
            probe = Counted(values[-1])
            self.assertIn(probe, s)
            self.assertEqual(probe.calls, 1, domain)
            if BULK:
                probes = [Counted(v) for v in values]
                self.assertEqual(s.contains_integers(probes), [True] * len(values))
                self.assertEqual([k.calls for k in probes], [1] * len(probes), domain)

    def test_integer_subclasses_keep_their_value(self):
        class Shifted(int):
            def __index__(self):
                return 99

        for width in (8, 64, 128, 1024):
            s = Set([Tagged(7), Color.RED, Shifted(5)], width=width)
            self.assertEqual(list(s), [3, 5, 7])
            self.assertIn(Tagged(7), s)
            self.assertIn(Color.RED, s)
            self.assertIn(Shifted(5), s)
            self.assertNotIn(Tagged(99), s)

    def test_no_size_is_requested_from_the_input(self):
        for kind in (Interrupting, InterruptingList):
            kind.asked = 0
            for width in (8, 64, 1024):
                self.assertEqual(list(Set(kind([7, 2, 7]), width=width)), [2, 7])
                if BULK:
                    self.assertEqual(Set([2], width=width).contains_integers(kind([7, 2])), [False, True])
            self.assertEqual(kind.asked, 0, kind.__name__)
        self.assertEqual(list(Set(Lying([7, 2, 7]), width=1024)), [2, 7])

    def test_input_larger_than_the_first_reservation(self):
        # 600,000 keys of 128 bytes exceed 64 MiB, so the buffer must grow.
        self.assertEqual(list(Set([7] * 600_000, width=1024)), [7])
        self.assertEqual(list(Set((7,) * 600_000, width=1024)), [7])


class Membership(unittest.TestCase):
    def probes(self, keys, length):
        near = set(keys)
        for k in keys:
            near |= {k - 1, k + 1}
        return sorted(k for k in near if 0 <= k < length)

    def test_keys_and_neighbors_in_every_domain(self):
        rng = random.Random(8_007)
        for domain, length in domains():
            keys = sample(rng, length)[::2]
            model = set(keys)
            probes = self.probes(sample(rng, length), length)
            expected = [p in model for p in probes]
            listed = Set(keys, **domain)
            rest = ~listed
            with self.subTest(domain=domain):
                self.assertEqual([p in listed for p in probes], expected)
                self.assertEqual([p in rest for p in probes], [not e for e in expected])
                self.assertEqual(listed.contains_many(pack(probes, domain["width"])), expected)
                if BULK:
                    self.assertEqual(listed.contains_integers(probes), expected)
                    self.assertEqual(rest.contains_integers(probes), [not e for e in expected])
                    self.assertEqual((~rest).contains_integers(iter(probes)), expected)

    def test_probes_outside_the_domain_are_named(self):
        rng = random.Random(8_008)
        for domain, length in domains():
            good = sample(rng, length, count=4)
            listed = Set(good, **domain)
            over, negative = outside(domain, length)
            for s in (listed, ~listed, Set.odd_parity(**domain)):
                for bad, message in [(k, OUTSIDE) for k in over] + [(k, NEGATIVE) for k in negative]:
                    with self.subTest(domain=domain, bad=bad):
                        with self.assertRaisesRegex(ValueError, message):
                            bad in s
                        if BULK:
                            with self.assertRaisesRegex(ValueError, message):
                                s.contains_integers(good + [bad] + good)

    def test_probes_that_are_not_integers(self):
        for width in (8, 64, 128, 1024):
            for s in (Set([1, 0], width=width), ~Set([1], width=width), Set.odd_parity(width=width)):
                for bad in (True, False, 1.0, "1", b"\x01", None, (1,)):
                    with self.subTest(width=width, bad=bad):
                        with self.assertRaises(TypeError):
                            bad in s
                        if BULK:
                            with self.assertRaises(TypeError):
                                s.contains_integers([1, bad])


@unittest.skipUnless(BULK, "contains_integers is new in M8")
class IntegerLookups(unittest.TestCase):
    def test_order_and_duplicates_are_kept(self):
        s = Set([1, 4, 9], width=9, length=10)
        self.assertEqual(s.contains_integers([9, 2, 9, 9, 0, 4]), [True, False, True, True, False, True])
        self.assertEqual(s.contains_integers([]), [])
        self.assertEqual(s.contains_integers(()), [])
        self.assertEqual(s.contains_integers(range(10)), [k in (1, 4, 9) for k in range(10)])
        self.assertEqual(s.contains_integers(k for k in (4, 5)), [True, False])
        self.assertEqual(s.contains_integers({4: "a"}), [True])
        self.assertEqual(s.contains_integers(s), [True, True, True])
        answers = s.contains_integers([4, 5])
        self.assertIs(type(answers), list)
        self.assertIs(answers[0], True)
        self.assertIs(answers[1], False)

    def test_encoded_input_is_refused(self):
        s = Set([1, 4, 9], width=8)
        for encoded in (b"\x01\x04", bytearray(b"\x01"), memoryview(b"\x01"), "14", b"", ""):
            with self.subTest(encoded=encoded), self.assertRaisesRegex(TypeError, "contains_many"):
                s.contains_integers(encoded)
        for other in (5, None, 1.5):
            with self.subTest(other=other), self.assertRaises(TypeError):
                s.contains_integers(other)
        with self.assertRaises(TypeError):
            s.contains_integers()

    def test_the_first_bad_key_decides_and_nothing_is_returned(self):
        s = Set([1, 4, 9], width=8)
        cases = [([1, 256, "x"], ValueError), ([1, "x", 256], TypeError), ([-1, True], ValueError), ([True, -1], TypeError)]
        for keys, error in cases:
            with self.subTest(keys=keys), self.assertRaises(error):
                s.contains_integers(keys)
        source = iter([1, 4, 300, 9])
        with self.assertRaises(ValueError):
            s.contains_integers(source)
        self.assertEqual(list(source), [9])

    def test_every_layout_and_kind_of_set_agrees_with_in(self):
        rng = random.Random(8_009)
        values = sorted({v for v in range(300) if v * v % 7 < 3} | {299})
        probes = [rng.randrange(300) for _ in range(500)]
        expected = [p in set(values) for p in probes]
        data = pack(values, 9)
        domain = dict(width=9, length=300)
        seen = set()
        for layout in (None, "packed", "projected", "masked_list", "dense", "masked_exceptions", "dense_exceptions"):
            try:
                s = Set.from_sorted_bytes(data, layout=layout, max_bytes=1 << 26, **domain)
            except ImportRefused:
                continue
            seen.add(s.layout)
            self.assertEqual(s.contains_integers(probes), expected, layout)
            self.assertEqual(s.contains_integers(probes), s.contains_many(pack(probes, 9)), layout)
        self.assertIn("packed", seen)
        self.assertGreater(len(seen), 1)
        parity = Set.odd_parity(**domain)
        odd = [bin(p).count("1") % 2 == 1 for p in probes]
        self.assertEqual(parity.contains_integers(probes), odd)
        self.assertEqual((~parity).contains_integers(probes), [not o for o in odd])
        both = parity & Set(values, **domain)
        self.assertEqual(both.contains_integers(probes), [o and e for o, e in zip(odd, expected)])

    def test_shared_across_threads(self):
        s = Set(range(0, 4_000, 2), width=1024)
        probes = list(range(4_000))
        expected = [p % 2 == 0 for p in probes]
        with ThreadPoolExecutor(4) as pool:
            for result in pool.map(s.contains_integers, [probes] * 16):
                self.assertEqual(result, expected)


class Subsets(unittest.TestCase):
    def compare(self, a, b, x, y, label):
        self.assertEqual(a <= b, x <= y, label)
        self.assertEqual(a < b, x < y, label)
        self.assertEqual(a >= b, x >= y, label)
        self.assertEqual(a > b, x > y, label)
        self.assertEqual(a.issubset(b), x <= y, label)

    def test_every_pair_in_a_small_domain(self):
        universe = frozenset(range(5))
        domain = dict(width=3, length=5)
        operands = []
        for mask in range(32):
            values = frozenset(i for i in range(5) if mask >> i & 1)
            listed = Set(values, **domain)
            operands.append((listed, values))
            # The same members held as a complement and as an edited result.
            operands.append((~Set(universe - values, **domain), values))
            operands.append((listed | listed, values))
        for a, x in operands:
            self.assertTrue(a <= a and a >= a and a.issubset(a))
            self.assertFalse(a < a or a > a)
            for b, y in operands:
                self.compare(a, b, x, y, (sorted(x), sorted(y)))

    def test_random_related_pairs(self):
        rng = random.Random(8_010)
        for width in (11, 64, 130, 1024):
            domain = dict(width=width, length=2_000)
            for _ in range(60):
                y = frozenset(rng.sample(range(2_000), rng.randrange(0, 400)))
                choice = rng.randrange(5)
                if choice == 0:
                    x = y
                elif choice == 1:
                    x = frozenset(rng.sample(sorted(y), len(y) // 2))
                elif choice == 2:
                    x = y | {rng.randrange(2_000)}
                elif choice == 3:
                    # Same size, one member swapped.
                    x = frozenset(sorted(y)[1:]) | {next(v for v in range(2_000) if v not in y)}
                else:
                    x = frozenset(rng.sample(range(2_000), rng.randrange(0, 400)))
                a, b = Set(x, **domain), Set(y, **domain)
                self.compare(a, b, x, y, (width, choice))
                self.compare(~a, ~b, frozenset(range(2_000)) - x, frozenset(range(2_000)) - y, (width, choice))
                self.compare(a, ~b, x, frozenset(range(2_000)) - y, (width, choice))

    def test_a_different_domain_is_reported_before_any_size(self):
        small = dict(width=8)
        pairs = [
            # Larger on the left, where size alone would answer.
            (Set([1, 2, 3], **small), Set([1], width=9)),
            (Set([1, 2, 3], **small), Set([1], width=8, length=200)),
            # Empty on the left, where no count is needed.
            (Set(**small), Set([1], width=9)),
            (Set(**small), Set(width=8, length=0)),
            # Equal sizes and equal members.
            (Set([1], **small), Set([1], width=9)),
            (Set([1], **small), Set([1], width=1024)),
            # Rules and complements.
            (~Set([1], **small), Set([1], width=9)),
            (Set.odd_parity(**small), Set.odd_parity(width=8, length=255)),
            (Set.odd_parity(width=1024), ~Set(width=1023)),
        ]
        for index, (a, b) in enumerate(pairs):
            for left, right in ((a, b), (b, a)):
                calls = [
                    lambda: left <= right, lambda: left < right,
                    lambda: left >= right, lambda: left > right,
                    lambda: left.issubset(right),
                ]
                for position, call in enumerate(calls):
                    with self.subTest(pair=index, call=position):
                        with self.assertRaisesRegex(ValueError, "width|length|domain"):
                            call()
            # Equality across domains stays false and never raises.
            self.assertFalse(a == b)
            self.assertTrue(a != b)

    def test_sizes_settle_symbolic_comparisons(self):
        parity = Set.odd_parity(width=1024)
        everything = ~Set(width=1024)
        nothing = Set(width=1024)
        finite = Set([1, 2, 3], width=1024)
        self.assertTrue(parity <= everything and parity < everything)
        self.assertFalse(everything <= parity or everything < parity)
        self.assertTrue(everything >= parity and everything > parity)
        # Equal sizes: 2**1023 members each and nothing shared.
        self.assertFalse(parity <= ~parity or parity < ~parity or parity > ~parity)
        self.assertTrue(parity <= parity and parity >= parity)
        self.assertFalse(parity < parity)
        self.assertTrue(parity <= ~~parity and ~~parity <= parity)
        self.assertFalse(parity < ~~parity)
        for s in (parity, everything, finite, nothing):
            self.assertTrue(nothing <= s and nothing.issubset(s))
            self.assertEqual(nothing < s, bool(s))
            self.assertEqual(s <= nothing, not s)
        self.assertFalse(finite <= parity, "3 has two bits set")
        self.assertTrue(Set([1, 2], width=1024) < parity)
        self.assertTrue(parity > Set([1, 2], width=1024))

    def test_other_types_are_not_sets(self):
        a = Set([2, 7], width=8)
        for other in ({2, 7}, frozenset({2}), [2, 7], 7, None):
            with self.subTest(other=other):
                for call in (lambda: a <= other, lambda: a < other, lambda: a >= other, lambda: a > other,
                             lambda: other <= a, lambda: other < a, lambda: a.issubset(other)):
                    with self.assertRaises(TypeError):
                        call()


if __name__ == "__main__":
    unittest.main()
