"""M7 acceptance contract for the Python surface.

Paired with crates/sultanset/tests/api_contract.rs. Both files use the same
fixtures and expected numbers, so a difference between languages is a finding.
Expected values come from plain Python integers and sets in this file.

Surface under test:

    from sultanset import ImportRefused, Set
    Set(iterable=(), *, width, length=None)        immutable, exact, adaptive
    Set.from_sorted_bytes(data, *, width, length=None, max_bytes=None, layout=None)
    Set.odd_parity(*, width, length=None)              odd bit count, symbolic
    .cardinality() .count_below(end) .select(index)
    .members(start, stop, *, limit) .intersection_count(other)
    in, iter, len, bool, ~, |, &, ^, -

Run with the built module importable:

    python -m unittest discover -s bindings/python/tests -p "test_contract.py" -v

Classes named Inferred* hold policies the contract implies without stating.
A policy refusal raises ImportRefused. Other exceptions fail the test.
"""

import sys
import unittest

from sultanset import ImportRefused, Set

LAYOUTS = (
    "packed",
    "projected",
    "masked_list",
    "dense",
    "masked_exceptions",
    "dense_exceptions",
)


def odd_bits(value):
    return bin(value).count("1") % 2 == 1


def odd_below(end):
    """Integers in [0, end) with an odd number of one bits."""
    return end // 2 + (end % 2 == 1 and odd_bits(end - 1))


def pack(values, width):
    size = (width + 7) // 8
    return b"".join(value.to_bytes(size, "big") for value in values)


def every_layout(testcase, data, **domain):
    """The default import plus every layout that can be forced for this input."""
    sets = [("default", Set.from_sorted_bytes(data, **domain))]
    for layout in LAYOUTS:
        try:
            forced = Set.from_sorted_bytes(data, layout=layout, max_bytes=1 << 26, **domain)
        except ImportRefused:
            continue
        testcase.assertEqual(forced.layout, layout)
        sets.append((layout, forced))
    testcase.assertIn("packed", [name for name, _ in sets], "packed is always feasible")
    return sets


class OracleCheck(unittest.TestCase):
    def test_closed_form_matches_a_scan(self):
        count = 0
        for end in range(1025):
            self.assertEqual(odd_below(end), count, end)
            count += odd_bits(end)


class FirstExercise(unittest.TestCase):
    """[7, 2, 7] in [0, 10)."""

    def setUp(self):
        self.set = Set([7, 2, 7], width=64, length=10)

    def test_membership_and_counts(self):
        s = self.set
        self.assertIn(7, s)
        self.assertIn(2, s)
        self.assertNotIn(3, s)
        self.assertNotIn(0, s)
        self.assertNotIn(9, s)
        self.assertEqual(s.cardinality(), 2)
        self.assertIs(type(s.cardinality()), int)
        self.assertEqual(len(s), 2)
        self.assertTrue(s)

    def test_half_open_window(self):
        s = self.set
        self.assertEqual(s.members(2, 7, limit=10), [2])
        self.assertEqual(s.members(0, 10, limit=2), [2, 7])
        self.assertEqual(s.members(7, 10, limit=1), [7])
        self.assertEqual(s.members(7, 7, limit=0), [])
        self.assertEqual(s.members(3, 7, limit=0), [])
        self.assertEqual(s.members(10, 10, limit=0), [])
        self.assertIs(type(s.members(2, 7, limit=10)[0]), int)

    def test_excess_members_raise(self):
        s = self.set
        with self.assertRaises(OverflowError):
            s.members(0, 10, limit=1)
        with self.assertRaises(OverflowError):
            s.members(2, 3, limit=0)

    def test_limit_is_a_required_keyword(self):
        with self.assertRaises(TypeError):
            self.set.members(0, 10)
        with self.assertRaises(TypeError):
            self.set.members(0, 10, 2)

    def test_count_below_excludes_a_present_endpoint(self):
        s = self.set
        self.assertEqual(s.count_below(0), 0)
        self.assertEqual(s.count_below(2), 0)
        self.assertEqual(s.count_below(7), 1)
        self.assertEqual(s.count_below(8), 2)
        self.assertIs(type(s.count_below(8)), int)

    def test_select(self):
        s = self.set
        self.assertEqual(s.select(0), 2)
        self.assertEqual(s.select(1), 7)
        self.assertIsNone(s.select(2))
        self.assertIsNone(s.select(2**70))

    def test_ten_is_an_endpoint_and_not_a_key(self):
        s = self.set
        self.assertEqual(s.count_below(10), 2)
        self.assertEqual(s.members(0, 10, limit=2), [2, 7])
        with self.assertRaises(ValueError):
            10 in s
        with self.assertRaises(ValueError):
            Set([2, 10], width=64, length=10)
        with self.assertRaises(ValueError):
            s.count_below(11)
        with self.assertRaises(ValueError):
            s.members(0, 11, limit=10)

    def test_intersection_count(self):
        s = self.set
        other = Set([9, 7, 0], width=64, length=10)
        self.assertEqual(s.intersection_count(other), 1)
        self.assertEqual(other.intersection_count(s), 1)
        self.assertEqual(s.intersection_count(s), 2)
        self.assertIs(type(s.intersection_count(other)), int)

    def test_complement(self):
        s = self.set
        rest = ~s
        self.assertIsInstance(rest, Set)
        self.assertEqual(rest.cardinality(), 8)
        self.assertEqual(rest.members(0, 10, limit=8), [0, 1, 3, 4, 5, 6, 8, 9])
        self.assertIn(3, rest)
        self.assertNotIn(7, rest)
        self.assertEqual(rest.count_below(7), 6)
        self.assertEqual(s.intersection_count(rest), 0)
        self.assertEqual((~rest).members(0, 10, limit=2), [2, 7])
        with self.assertRaises(ValueError):
            10 in rest

    def test_iteration_is_ascending_and_repeatable(self):
        s = self.set
        self.assertEqual(list(s), [2, 7])
        self.assertEqual(list(s), [2, 7])
        self.assertEqual(sorted(s, reverse=True), [7, 2])
        first, second = iter(s), iter(s)
        self.assertEqual(next(first), 2)
        self.assertEqual(next(second), 2)

    def test_no_mutators(self):
        for name in ("add", "remove", "discard", "update", "clear", "pop"):
            self.assertFalse(hasattr(self.set, name), name)


class Construction(unittest.TestCase):
    def test_any_iterable_of_integers(self):
        expected = [2, 7]
        sources = [
            [7, 2, 7],
            (2, 7),
            {7, 2},
            frozenset({2, 7}),
            range(2, 8, 5),
            (v for v in (7, 7, 2, 2)),
            iter([7, 2]),
            {7: "a", 2: "b"},
        ]
        for source in sources:
            with self.subTest(source=type(source).__name__):
                self.assertEqual(list(Set(source, width=64, length=10)), expected)

    def test_another_set_is_an_iterable(self):
        first = Set([7, 2], width=64, length=10)
        self.assertEqual(list(Set(first, width=64, length=10)), [2, 7])
        self.assertEqual(list(Set(first, width=8)), [2, 7])

    def test_empty(self):
        for empty in (Set(width=8), Set([], width=8), Set((), width=72, length=5)):
            self.assertEqual(empty.cardinality(), 0)
            self.assertEqual(len(empty), 0)
            self.assertFalse(empty)
            self.assertEqual(list(empty), [])
            self.assertIsNone(empty.select(0))
            self.assertEqual(empty.count_below(5), 0)
            self.assertNotIn(0, empty)
            self.assertEqual(empty.members(0, 5, limit=0), [])

    def test_width_is_a_required_keyword(self):
        with self.assertRaises(TypeError):
            Set([1])
        with self.assertRaises(TypeError):
            Set([1], 8)
        with self.assertRaises(TypeError):
            Set.odd_parity()
        with self.assertRaises(TypeError):
            Set.odd_parity(8)
        with self.assertRaises(TypeError):
            Set.from_sorted_bytes(b"\x01")
        with self.assertRaises(TypeError):
            Set.from_sorted_bytes(b"\x01", 8)

    def test_width_bounds(self):
        for width in (0, -1, 1025, 2**70):
            with self.subTest(width=width), self.assertRaises(ValueError):
                Set(width=width)
        for width in (True, 8.0, "8", None):
            with self.subTest(width=width), self.assertRaises(TypeError):
                Set(width=width)
        self.assertEqual(Set([1], width=1).cardinality(), 1)
        self.assertEqual(Set([2**1024 - 1], width=1024).select(0), 2**1024 - 1)

    def test_length_bounds(self):
        with self.assertRaises(ValueError):
            Set(width=8, length=257)
        with self.assertRaises(ValueError):
            Set(width=8, length=-1)
        with self.assertRaises(ValueError):
            Set.odd_parity(width=8, length=257)
        for length in (True, 10.0, "10"):
            with self.subTest(length=length), self.assertRaises(TypeError):
                Set(width=8, length=length)
        # An explicit full length is the default domain.
        full = Set([255], width=8, length=256)
        self.assertEqual(full.intersection_count(Set([255, 0], width=8)), 1)
        self.assertEqual((~full).cardinality(), 255)

    def test_zero_length_has_an_endpoint_and_no_key(self):
        nothing = Set(width=8, length=0)
        self.assertEqual(nothing.cardinality(), 0)
        self.assertEqual(nothing.count_below(0), 0)
        self.assertEqual((~nothing).cardinality(), 0)
        self.assertFalse(~nothing)
        with self.assertRaises(ValueError):
            0 in nothing
        with self.assertRaises(ValueError):
            Set([0], width=8, length=0)

    def test_keys_must_be_integers(self):
        for key in (True, False, 1.0, "1", b"\x01", None, (1,), 1 + 0j):
            with self.subTest(key=key), self.assertRaises(TypeError):
                Set([1, key], width=8)
        with self.assertRaises(TypeError):
            Set(5, width=8)
        with self.assertRaises(TypeError):
            Set("12", width=8)

    def test_keys_must_be_in_the_domain(self):
        cases = [
            ([-1], dict(width=8)),
            ([256], dict(width=8)),
            ([2**64], dict(width=64)),
            ([300], dict(width=9, length=300)),
            ([2**1024], dict(width=1024)),
            ([0, 1, 2, -(2**70)], dict(width=64)),
        ]
        for keys, domain in cases:
            with self.subTest(keys=keys), self.assertRaises(ValueError):
                Set(keys, **domain)
        # 256 must not wrap to the member 0.
        self.assertEqual(list(Set([255, 0], width=8)), [0, 255])
        self.assertEqual(list(Set([299, 256, 7], width=9, length=300)), [7, 256, 299])

    def test_membership_probe_policies(self):
        s = Set([255, 0, 1], width=8)
        for key in (True, False, 1.0, "1", None, b"\x01"):
            with self.subTest(key=key), self.assertRaises(TypeError):
                key in s
        for key in (-1, 256, 2**64, 2**1024):
            with self.subTest(key=key), self.assertRaises(ValueError):
                key in s
        parity = Set.odd_parity(width=8)
        with self.assertRaises(TypeError):
            True in parity
        with self.assertRaises(ValueError):
            256 in parity
        with self.assertRaises(ValueError):
            -1 in ~s

    def test_wide_domains_zero_extend(self):
        s = Set([2**64 - 1, 0], width=1024)
        self.assertIn(2**64 - 1, s)
        self.assertNotIn(2**64 - 2, s)
        self.assertNotIn(2**64, s)
        self.assertEqual(s.select(1), 2**64 - 1)


class SortedBytes(unittest.TestCase):
    def test_same_set_as_the_unordered_constructor(self):
        strict = Set.from_sorted_bytes(pack([2, 7], 64), width=64, length=10)
        self.assertEqual(list(strict), [2, 7])
        self.assertEqual(strict.cardinality(), 2)
        self.assertEqual(strict.intersection_count(Set([7, 2, 7], width=64, length=10)), 2)
        self.assertEqual((~strict).cardinality(), 8)

    def test_empty_buffer(self):
        empty = Set.from_sorted_bytes(b"", width=72)
        self.assertEqual(empty.cardinality(), 0)
        self.assertFalse(empty)
        self.assertEqual(list(empty), [])

    def test_odd_width_uses_whole_bytes(self):
        s = Set.from_sorted_bytes(bytes([0, 7, 1, 0, 1, 43]), width=9, length=300)
        self.assertEqual(list(s), [7, 256, 299])
        self.assertEqual(s.count_below(300), 3)

    def test_strict_order_and_shape(self):
        domain = dict(width=64, length=10)
        bad = {
            "descending": pack([7, 2], 64),
            "duplicate": pack([7, 7], 64),
            "out of domain": pack([2, 10], 64),
            "short key": pack([2], 64)[:7],
            "trailing bytes": pack([2], 64) + b"\x00\x00\x00",
        }
        for name, data in bad.items():
            with self.subTest(name), self.assertRaises(ValueError):
                Set.from_sorted_bytes(data, **domain)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(bytes([0xFE, 0x00]), width=9, length=300)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(bytes([0x02, 0x00]), width=9)

    def test_data_must_be_bytes(self):
        for data in ("\x02", [2], 2, None):
            with self.subTest(data=data), self.assertRaises(TypeError):
                Set.from_sorted_bytes(data, width=8)

    def test_layout_names(self):
        data = pack(range(0, 4000, 4), 64)
        packed = Set.from_sorted_bytes(data, width=64, layout="packed")
        self.assertEqual(packed.cardinality(), 1000)
        for name in ("Packed", "PACKED", "masked-list", "MaskedList", "bitmap", ""):
            with self.subTest(layout=name), self.assertRaises(ValueError):
                Set.from_sorted_bytes(data, width=64, layout=name)
        for name in (1, True, b"packed"):
            with self.subTest(layout=name), self.assertRaises(TypeError):
                Set.from_sorted_bytes(data, width=64, layout=name)
        # None means the default choice.
        chosen = Set.from_sorted_bytes(data, width=64, layout=None, max_bytes=None)
        self.assertEqual(list(chosen), list(packed))

    def test_layout_never_changes_an_answer(self):
        values = [v for v in range(300) if v * v % 7 < 3 or v == 299]
        data = pack(values, 9)
        parity = Set.odd_parity(width=9, length=300)
        for name, s in every_layout(self, data, width=9, length=300):
            with self.subTest(layout=name):
                self.assertEqual(list(s), values)
                for end in range(301):
                    below = sum(v < end for v in values)
                    self.assertEqual(s.count_below(end), below, end)
                    if end < 300:
                        self.assertEqual(end in s, end in values, end)
                self.assertEqual(s.intersection_count(parity), sum(map(odd_bits, values)))
                self.assertEqual((~s).cardinality(), 300 - len(values))
        for end in range(301):
            self.assertEqual(parity.count_below(end), odd_below(end), end)

    def test_byte_budget_refusal_keeps_the_input(self):
        values = list(range(0, 4000, 4))
        data = pack(values, 64)
        copy = bytes(bytearray(data))
        with self.assertRaises(ImportRefused) as caught:
            Set.from_sorted_bytes(data, width=64, max_bytes=16)
        self.assertNotIsInstance(caught.exception, TypeError)
        self.assertTrue(str(caught.exception))
        self.assertEqual(data, copy)
        # Return to defaults with the same object, then with a generous cap.
        self.assertEqual(list(Set.from_sorted_bytes(data, width=64)), values)
        roomy = Set.from_sorted_bytes(data, width=64, max_bytes=1 << 26)
        self.assertEqual(list(roomy), values)
        # Malformed input is reported before the budget.
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(pack([7, 2], 64), width=64, max_bytes=1)

    def test_budget_argument_policies(self):
        data = pack([2, 7], 64)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(data, width=64, max_bytes=-1)
        for budget in (True, 16.0, "16"):
            with self.subTest(budget=budget), self.assertRaises(TypeError):
                Set.from_sorted_bytes(data, width=64, max_bytes=budget)


LENGTH_72 = 2**71 + 12_345
VALUES_72 = (
    [5, 2**64 - 1]
    + [2**68 + i * i * 31 + i for i in range(1000)]
    + [LENGTH_72 - 1]
)


class Clipped72(unittest.TestCase):
    """A positional round trip with about 1,000 nine-byte keys and an outlier."""

    @classmethod
    def setUpClass(cls):
        cls.domain = dict(width=72, length=LENGTH_72)
        cls.data = pack(VALUES_72, 72)
        shuffled = VALUES_72[::-1]
        shuffled = shuffled[337:] + shuffled[:337] + [VALUES_72[500]]
        cls.imported = Set(shuffled, **cls.domain)
        cls.other_values = VALUES_72[::3] + [6, 2**68 + 1, LENGTH_72 - 2]
        cls.other = Set(cls.other_values, **cls.domain)
        cls.parity = Set.odd_parity(**cls.domain)

    def variants(self):
        return every_layout(self, self.data, **self.domain) + [("iterable", self.imported)]

    def test_fixture(self):
        self.assertEqual(len(VALUES_72), 1003)
        self.assertEqual(len(self.data), 9 * 1003)
        self.assertEqual(VALUES_72, sorted(set(VALUES_72)))

    def test_rank_of_select_is_the_index(self):
        for name, s in self.variants():
            with self.subTest(layout=name):
                self.assertEqual(s.cardinality(), 1003)
                self.assertEqual(len(s), 1003)
                for index, value in enumerate(VALUES_72):
                    self.assertEqual(s.select(index), value, index)
                    self.assertEqual(s.count_below(value), index, index)
                    self.assertEqual(s.count_below(value + 1), index + 1, index)
                self.assertIsNone(s.select(1003))
                self.assertEqual(list(s), VALUES_72)

    def test_the_length_is_an_endpoint_and_not_a_key(self):
        for name, s in self.variants():
            with self.subTest(layout=name):
                self.assertEqual(s.count_below(LENGTH_72), 1003)
                self.assertEqual(s.count_below(LENGTH_72 - 1), 1002)
                self.assertIn(LENGTH_72 - 1, s)
                with self.assertRaises(ValueError):
                    s.count_below(LENGTH_72 + 1)
                with self.assertRaises(ValueError):
                    LENGTH_72 in s
                with self.assertRaises(ValueError):
                    2**72 in s
        with self.assertRaises(ValueError):
            Set([LENGTH_72], **self.domain)
        with self.assertRaises(ValueError):
            Set.from_sorted_bytes(pack([LENGTH_72], 72), **self.domain)

    def test_small_probes_in_a_wide_domain(self):
        for name, s in self.variants():
            with self.subTest(layout=name):
                self.assertIn(5, s)
                self.assertIn(2**64 - 1, s)
                self.assertNotIn(6, s)
                self.assertNotIn(2**64 - 2, s)
                self.assertNotIn(2**64, s)

    def test_from_a_member_through_the_end(self):
        tail = VALUES_72[990:]
        for name, s in self.variants():
            with self.subTest(layout=name):
                self.assertEqual(s.members(tail[0], LENGTH_72, limit=13), tail)
                self.assertEqual(s.members(tail[0], LENGTH_72, limit=10**9), tail)
                self.assertEqual(s.members(tail[0] + 1, LENGTH_72 - 1, limit=11), tail[1:-1])
                with self.assertRaises(OverflowError):
                    s.members(tail[0], LENGTH_72, limit=12)

    def test_one_count_for_every_operand_kind(self):
        odd = sum(map(odd_bits, VALUES_72))
        variants = self.variants()
        for name, s in variants:
            with self.subTest(layout=name):
                self.assertEqual(s.intersection_count(self.other), 335)
                self.assertEqual(self.other.intersection_count(s), 335)
                self.assertEqual(s.intersection_count(self.parity), odd)
                self.assertEqual(self.parity.intersection_count(s), odd)
                self.assertEqual(s.intersection_count(~self.other), 1003 - 335)
                for _, peer in variants:
                    self.assertEqual(s.intersection_count(peer), 1003)

    def test_operators_agree_with_counts(self):
        s, other = self.imported, self.other
        self.assertEqual((s & other).cardinality(), 335)
        self.assertEqual((s | other).cardinality(), 1003 + 3)
        self.assertEqual((s - other).cardinality(), 1003 - 335)
        self.assertEqual((s ^ other).cardinality(), 1003 - 335 + 3)
        self.assertEqual((other - s).members(0, LENGTH_72, limit=3), [6, 2**68 + 1, LENGTH_72 - 2])
        self.assertEqual((~s).cardinality(), LENGTH_72 - 1003)
        self.assertEqual((~s).count_below(2**68), 2**68 - 2)


class Clipped128(unittest.TestCase):
    LENGTH = 2**120 + 17
    B = 2**112

    def setUp(self):
        self.domain = dict(width=128, length=self.LENGTH)
        b = self.B
        self.set = Set([b + 7, b + 2, b + 7, self.LENGTH - 1], **self.domain)
        self.parity = Set.odd_parity(**self.domain)

    def test_three_distinct_members(self):
        s, b, length = self.set, self.B, self.LENGTH
        self.assertEqual(s.cardinality(), 3)
        self.assertEqual(list(s), [b + 2, b + 7, length - 1])
        self.assertEqual(s.count_below(b + 7), 1)
        self.assertEqual(s.count_below(b + 8), 2)
        self.assertEqual(s.count_below(length - 1), 2)
        self.assertEqual(s.count_below(length), 3)
        self.assertEqual(s.select(2), length - 1)
        self.assertNotIn(7, s)
        for end in (length + 1, 2**128, 2**128 + 1):
            with self.subTest(end=end), self.assertRaises(ValueError):
                s.count_below(end)
        with self.assertRaises(ValueError):
            Set([length], **self.domain)
        with self.assertRaises(ValueError):
            length in s

    def test_one_call_counts_against_an_inventory_and_a_rule(self):
        s, b, length = self.set, self.B, self.LENGTH
        inventory = Set([b + 2, length - 1, 5], **self.domain)
        self.assertEqual(s.intersection_count(inventory), 2)
        self.assertEqual(s.intersection_count(self.parity), 0, "all three have an even bit count")
        self.assertEqual(inventory.intersection_count(self.parity), 0)
        one_bit = Set([b, b + 3, 2**120], **self.domain)
        self.assertEqual(one_bit.intersection_count(self.parity), 3)
        self.assertEqual(self.parity.intersection_count(one_bit), 3)

    def test_parity_in_a_clipped_domain(self):
        parity, length = self.parity, self.LENGTH
        # Below an even end exactly half qualify. 2**120 + 16 has two bits set.
        self.assertEqual(parity.cardinality(), 2**119 + 8)
        self.assertEqual(parity.cardinality(), odd_below(length))
        for end in (0, 1, 2, 3, 2**64, 2**120, 2**120 + 1, length - 1, length):
            self.assertEqual(parity.count_below(end), odd_below(end), end)
        self.assertEqual(parity.count_below(2**120 + 1), 2**119 + 1)
        with self.assertRaises(ValueError):
            parity.count_below(length + 1)
        self.assertIn(7, parity)
        self.assertNotIn(3, parity)
        self.assertNotIn(2**64 - 1, parity)
        self.assertIn(2**64 - 2, parity)
        self.assertNotIn(length - 1, parity)
        self.assertEqual((~parity).cardinality(), 2**119 + 9)
        self.assertEqual(parity.select(2**119 + 7), 2**120 + 15)
        self.assertIsNone(parity.select(2**119 + 8))


class Wide1024(unittest.TestCase):
    """Paging through 1,024-bit keys with a duplicate and an all-ones outlier."""

    COUNT = 100_000
    TOP = 2**1024 - 1

    @classmethod
    def setUpClass(cls):
        count = cls.COUNT
        # 7,919 is coprime to 100,000, so this visits every value once.
        shuffled = [(i * 7_919 + 13) % count for i in range(count)]
        cls.set = Set(shuffled + [cls.TOP, 4_242], width=1024)
        cls.parity = Set.odd_parity(width=1024)

    def test_counts(self):
        s, count = self.set, self.COUNT
        self.assertEqual(s.cardinality(), count + 1)
        self.assertEqual(len(s), count + 1)
        self.assertIn(0, s)
        self.assertIn(count - 1, s)
        self.assertNotIn(count, s)
        self.assertIn(self.TOP, s)
        self.assertNotIn(self.TOP - 1, s)
        self.assertEqual(s.count_below(count), count)
        self.assertEqual(s.count_below(2**1023), count)
        self.assertEqual(s.count_below(self.TOP), count, "the last address is excluded")
        self.assertEqual(s.count_below(2**1024), count + 1)
        with self.assertRaises(ValueError):
            s.count_below(2**1024 + 1)
        with self.assertRaises(ValueError):
            2**1024 in s

    def test_odd_integers_and_odd_bit_counts_differ(self):
        s, count = self.set, self.COUNT
        odd_integers = Set(list(range(1, count + 50, 2)) + [self.TOP], width=1024)
        self.assertEqual(s.intersection_count(odd_integers), 50_001)
        odd = sum(odd_bits(v) for v in range(count))
        self.assertNotEqual(odd, 50_001)
        self.assertEqual(s.intersection_count(self.parity), odd, "the outlier has 1,024 bits set")
        self.assertEqual(self.parity.intersection_count(s), odd)
        self.assertEqual((s & self.parity).cardinality(), odd)
        self.assertEqual((s - self.parity).cardinality(), count + 1 - odd)

    def test_last_ten_by_index_and_by_range(self):
        s, count = self.set, self.COUNT
        last = list(range(count - 9, count)) + [self.TOP]
        self.assertEqual([s.select(i) for i in range(count - 9, count + 1)], last)
        self.assertEqual(s.members(count - 9, 2**1024, limit=10), last)
        with self.assertRaises(OverflowError):
            s.members(count - 10, 2**1024, limit=10)
        self.assertIsNone(s.select(count + 1))

    def test_sorted_import_matches(self):
        count = self.COUNT
        data = pack(list(range(count)) + [self.TOP], 1024)
        strict = Set.from_sorted_bytes(data, width=1024)
        self.assertEqual(strict.cardinality(), count + 1)
        self.assertEqual(strict.intersection_count(self.set), count + 1)
        self.assertEqual((strict ^ self.set).cardinality(), 0)
        self.assertFalse(strict ^ self.set)

    def test_infeasible_bitmap_is_refused_and_the_input_survives(self):
        data = pack(list(range(2_000)) + [self.TOP], 1024)
        copy = bytes(bytearray(data))
        with self.assertRaises(ImportRefused) as caught:
            Set.from_sorted_bytes(data, width=1024, layout="dense")
        self.assertNotIsInstance(caught.exception, TypeError)
        self.assertTrue(str(caught.exception))
        self.assertEqual(data, copy)
        again = Set.from_sorted_bytes(data, width=1024)
        self.assertEqual(again.cardinality(), 2_001)
        self.assertEqual(again.select(2_000), self.TOP)


class Parity(unittest.TestCase):
    def test_it_counts_set_bits_not_odd_integers(self):
        parity = Set.odd_parity(width=64, length=10)
        self.assertEqual(parity.members(0, 10, limit=5), [1, 2, 4, 7, 8])
        for value in (0, 3, 5, 6, 9):
            self.assertNotIn(value, parity)
        self.assertEqual(parity.cardinality(), 5)
        self.assertEqual(parity.count_below(8), 4)
        self.assertEqual(parity.count_below(10), 5)
        with self.assertRaises(ValueError):
            10 in parity
        stock = Set([7, 2, 7], width=64, length=10)
        self.assertEqual(stock.intersection_count(parity), 2)
        self.assertEqual(parity.intersection_count(stock), 2)
        two_bits = Set([3, 5, 6, 9], width=64, length=10)
        self.assertEqual(two_bits.intersection_count(parity), 0)

    def test_full_1024_bits(self):
        parity = Set.odd_parity(width=1024)
        self.assertEqual(parity.cardinality(), 2**1023)
        self.assertIs(type(parity.cardinality()), int)
        self.assertEqual(parity.count_below(2**1024), 2**1023)
        self.assertEqual(parity.count_below(2**1023), 2**1022)
        self.assertEqual(parity.count_below(2**64), 2**63)
        for end, below in ((0, 0), (1, 0), (2, 1), (3, 2), (4, 2), (8, 4), (20, 10)):
            self.assertEqual(parity.count_below(end), below, end)
        self.assertIn(1, parity)
        self.assertIn(7, parity)
        self.assertNotIn(0, parity)
        self.assertNotIn(3, parity)
        self.assertNotIn(2**1024 - 1, parity)
        self.assertIn(2**1024 - 2, parity)
        self.assertTrue(parity)

    def test_select_on_a_rule(self):
        parity = Set.odd_parity(width=1024)
        self.assertEqual([parity.select(i) for i in range(5)], [1, 2, 4, 7, 8])
        self.assertEqual(parity.select(2**1023 - 1), 2**1024 - 2)
        self.assertIsNone(parity.select(2**1023))
        for index in (9, 2**64, 2**700 + 3):
            self.assertEqual(parity.count_below(parity.select(index)), index)

    def test_bounded_export_and_refused_expansion(self):
        parity = Set.odd_parity(width=1024)
        ten = [1, 2, 4, 7, 8, 11, 13, 14, 16, 19]
        self.assertEqual(parity.members(0, 20, limit=10), ten)
        self.assertEqual(parity.members(0, 21, limit=10), ten)
        with self.assertRaises(OverflowError):
            parity.members(0, 22, limit=10)
        with self.assertRaises(OverflowError):
            parity.members(0, 2**1024, limit=10)
        with self.assertRaises(OverflowError):
            parity.members(0, 2**1024, limit=10**6)
        top = 2**1024
        self.assertEqual(parity.members(top - 4, top, limit=2), [top - 3, top - 2])

    def test_a_rule_is_not_iterable(self):
        for parity in (Set.odd_parity(width=1024), Set.odd_parity(width=4), Set.odd_parity(width=8, length=1)):
            with self.assertRaises(TypeError):
                iter(parity)
            with self.assertRaises(TypeError):
                list(parity)
            with self.assertRaises(TypeError):
                for _ in parity:
                    break

    def test_intersection_with_a_finite_inventory(self):
        parity = Set.odd_parity(width=1024)
        finite = Set([1, 2, 3, 4, 7, 8, 11, 12], width=1024)
        self.assertEqual(finite.intersection_count(parity), 6)
        self.assertEqual(parity.intersection_count(finite), 6)
        both = parity & finite
        self.assertEqual(both.cardinality(), 6)
        self.assertEqual(both.members(0, 2**1024, limit=6), [1, 2, 4, 7, 8, 11])
        self.assertEqual((finite & parity).members(0, 2**1024, limit=6), [1, 2, 4, 7, 8, 11])
        self.assertEqual((finite - parity).members(0, 2**1024, limit=2), [3, 12])

    def test_an_empty_rule(self):
        # Zero is the only address and it has no bits set.
        parity = Set.odd_parity(width=8, length=1)
        self.assertEqual(parity.cardinality(), 0)
        self.assertFalse(parity)
        self.assertEqual(len(parity), 0)
        self.assertNotIn(0, parity)
        self.assertEqual(parity.members(0, 1, limit=0), [])
        self.assertIsNone(parity.select(0))

    def test_mismatched_domain_explains_itself(self):
        parity = Set.odd_parity(width=1024)
        others = [
            Set([1], width=1023),
            Set([1], width=1024, length=2**1023),
            Set.odd_parity(width=1024, length=2**1024 - 1),
            Set([1], width=64),
        ]
        for other in others:
            for a, b in ((parity, other), (other, parity)):
                with self.assertRaises(ValueError) as caught:
                    a.intersection_count(b)
                self.assertRegex(str(caught.exception).lower(), "width|length|domain")


class Algebra(unittest.TestCase):
    """Every operator on every pair, against frozenset arithmetic in [0, 10)."""

    @classmethod
    def setUpClass(cls):
        domain = dict(width=64, length=10)
        cls.universe = frozenset(range(10))
        lists = [[], [0], [9], [2, 7], [1, 2, 4, 7, 8], [0, 3, 5, 6, 9], list(range(10))]
        cls.operands = [(Set(keys, **domain), frozenset(keys)) for keys in lists]
        cls.operands += [(~s, cls.universe - model) for s, model in cls.operands[:4]]
        odd = frozenset(v for v in range(10) if odd_bits(v))
        parity = Set.odd_parity(**domain)
        cls.operands += [(parity, odd), (~parity, cls.universe - odd)]
        cls.operands.append((Set.from_sorted_bytes(pack([2, 7], 64), **domain), frozenset({2, 7})))

    def check(self, result, model, label):
        self.assertIsInstance(result, Set, label)
        expected = sorted(model)
        self.assertEqual(result.cardinality(), len(expected), label)
        self.assertEqual(result.members(0, 10, limit=10), expected, label)
        self.assertEqual(bool(result), bool(expected), label)
        self.assertEqual(len(result), len(expected), label)
        for value in range(10):
            self.assertEqual(value in result, value in model, (label, value))
        for end in range(11):
            self.assertEqual(result.count_below(end), sum(v < end for v in model), (label, end))
        for index in range(11):
            wanted = expected[index] if index < len(expected) else None
            self.assertEqual(result.select(index), wanted, (label, index))

    def test_operands_match_their_models(self):
        for index, (s, model) in enumerate(self.operands):
            self.check(s, model, index)

    def test_binary_operators(self):
        for i, (a, model_a) in enumerate(self.operands):
            for j, (b, model_b) in enumerate(self.operands):
                self.check(a | b, model_a | model_b, (i, "|", j))
                self.check(a & b, model_a & model_b, (i, "&", j))
                self.check(a ^ b, model_a ^ model_b, (i, "^", j))
                self.check(a - b, model_a - model_b, (i, "-", j))
                self.assertEqual(a.intersection_count(b), len(model_a & model_b), (i, j))
        # Operands are unchanged.
        self.test_operands_match_their_models()

    def test_complement(self):
        for i, (a, model) in enumerate(self.operands):
            self.check(~a, self.universe - model, ("~", i))
            self.check(~~a, model, ("~~", i))
            self.assertEqual(a.intersection_count(~a), 0)

    def test_mismatched_domains_raise(self):
        a = Set([2, 7], width=64, length=10)
        others = [
            Set([2, 7], width=64, length=11),
            Set([2, 7], width=64),
            Set([2, 7], width=72, length=10),
            Set([2, 7], width=63, length=10),
            Set.odd_parity(width=64, length=11),
            ~Set([2, 7], width=8),
        ]
        for index, b in enumerate(others):
            calls = [
                lambda: a | b, lambda: a & b, lambda: a ^ b, lambda: a - b,
                lambda: b | a, lambda: b & a, lambda: b ^ a, lambda: b - a,
                lambda: a.intersection_count(b), lambda: b.intersection_count(a),
            ]
            for position, call in enumerate(calls):
                with self.subTest(other=index, call=position), self.assertRaises(ValueError):
                    call()
        same = Set([7], width=64, length=10)
        self.assertEqual((a & same).members(0, 10, limit=1), [7])

    def test_other_types_are_unsupported_operands(self):
        a = Set([2, 7], width=64, length=10)
        for other in ({2, 7}, frozenset({2}), [2, 7], 7, None, "27", range(3)):
            calls = [
                lambda: a | other, lambda: a & other, lambda: a ^ other, lambda: a - other,
                lambda: other | a, lambda: other & a, lambda: other ^ a, lambda: other - a,
                lambda: a.intersection_count(other),
            ]
            for position, call in enumerate(calls):
                with self.subTest(other=other, call=position), self.assertRaises(TypeError):
                    call()
        with self.assertRaises(TypeError):
            -a
        with self.assertRaises(TypeError):
            a + a

    def test_symbolic_identities_at_1024_bits(self):
        full = 2**1024
        parity = Set.odd_parity(width=1024)
        finite = Set([1, 2, 3, full - 1], width=1024)
        self.assertEqual((parity ^ parity).cardinality(), 0)
        self.assertFalse(parity ^ parity)
        self.assertFalse(parity - parity)
        self.assertEqual((parity | ~parity).cardinality(), full)
        self.assertEqual((parity & ~parity).cardinality(), 0)
        self.assertEqual((~parity).cardinality(), full - 2**1023)
        self.assertEqual((~finite).cardinality(), full - 4)
        union = parity | finite
        self.assertEqual(union.cardinality(), 2**1023 + 2)
        self.assertEqual((~union).cardinality(), (~parity & ~finite).cardinality())
        self.assertEqual((~union).cardinality(), full - 2**1023 - 2)
        self.assertEqual((parity ^ finite).cardinality(), 2**1023 + 2 - 2)
        self.assertEqual((~finite).members(0, 6, limit=3), [0, 4, 5])
        self.assertEqual((~finite).count_below(full), full - 4)
        self.assertIn(full - 1, union)
        self.assertNotIn(full - 1, parity)


class LenAndBool(unittest.TestCase):
    def test_len_is_exact_or_refused(self):
        self.assertEqual(len(Set(range(1000), width=16)), 1000)
        big = [Set.odd_parity(width=1024), ~Set(width=64), ~Set([1], width=1024)]
        for s in big:
            with self.assertRaises(OverflowError):
                len(s)
            self.assertTrue(s)
            self.assertGreater(s.cardinality(), sys.maxsize)

    def test_the_boundary_is_sys_maxsize(self):
        width = sys.maxsize.bit_length() + 1
        # Below an even length exactly half the integers have odd parity.
        fits = Set.odd_parity(width=width, length=2 * sys.maxsize)
        self.assertEqual(fits.cardinality(), sys.maxsize)
        self.assertEqual(len(fits), sys.maxsize)
        over = Set.odd_parity(width=width, length=2 * sys.maxsize + 2)
        self.assertEqual(over.cardinality(), sys.maxsize + 1)
        with self.assertRaises(OverflowError):
            len(over)
        self.assertTrue(over)

    def test_truth_follows_the_count(self):
        self.assertFalse(Set(width=1024))
        self.assertTrue(~Set(width=1024))
        self.assertFalse(~~Set(width=1024))
        self.assertFalse(Set([3], width=8) & Set([4], width=8))
        self.assertTrue(Set([3], width=8) | Set([4], width=8))


class InferredPolicies(unittest.TestCase):
    """Implied by the key rules. Confirm or change each one deliberately."""

    def setUp(self):
        self.set = Set([7, 2, 7], width=64, length=10)

    def test_endpoints_and_indexes_reject_bool_and_non_integers(self):
        s = self.set
        for bad in (True, 1.0, "1", None):
            with self.subTest(bad=bad):
                with self.assertRaises(TypeError):
                    s.count_below(bad)
                with self.assertRaises(TypeError):
                    s.select(bad)
                with self.assertRaises(TypeError):
                    s.members(bad, 10, limit=10)
                with self.assertRaises(TypeError):
                    s.members(0, bad, limit=10)
                with self.assertRaises(TypeError):
                    s.members(0, 10, limit=bad)

    def test_negative_positions_are_errors_not_offsets_from_the_end(self):
        s = self.set
        with self.assertRaises(ValueError):
            s.count_below(-1)
        with self.assertRaises(ValueError):
            s.select(-1)
        with self.assertRaises(ValueError):
            s.members(-1, 10, limit=10)
        with self.assertRaises(ValueError):
            s.members(0, 10, limit=-1)

    def test_reversed_window_is_an_error(self):
        with self.assertRaises(ValueError):
            self.set.members(7, 2, limit=10)

    def test_huge_limit_is_accepted(self):
        self.assertEqual(self.set.members(0, 10, limit=2**200), [2, 7])


if __name__ == "__main__":
    unittest.main()
