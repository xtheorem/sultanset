"""Coverage checked against plain dict rows, itertools and Python sets."""
import itertools
import random
import unittest

from sultanset import Coverage, Requirement, Schema, Set

FIELDS = {"os": ["linux", "mac", "windows"], "v6": bool, "n": 4, "mode": ("a", "b", "c", "d", "e")}
VALUES = {"os": FIELDS["os"], "v6": [False, True], "n": range(16), "mode": FIELDS["mode"]}


def rows():
    """Every valid row with the key it should have, computed by position."""
    for os, v6, n, mode in itertools.product(*map(range, (3, 2, 16, 5))):
        row = dict(zip(FIELDS, (FIELDS["os"][os], bool(v6), n, FIELDS["mode"][mode])))
        yield ((os * 2 + v6) * 16 + n) * 8 + mode, row


def matches(case, row):
    # bool tests are scalars here. Everything else iterable is a choice list.
    for name, test in case.items():
        if isinstance(test, (range, list, tuple, set, frozenset)):
            if row[name] not in test:
                return False
        elif row[name] != test:
            return False
    return True


def random_case(rng):
    case = {}
    for name, values in VALUES.items():
        kind = rng.randrange(6)
        if kind == 0:
            case[name] = rng.choice(list(values))
        elif kind == 1:
            picked = rng.sample(list(values), rng.randrange(len(values) + 1))
            case[name] = rng.choice([list, tuple, set, frozenset])(picked)
        elif kind == 2 and name == "n":
            case[name] = range(rng.randrange(17), rng.randrange(17))
    return case


class CoverageTests(unittest.TestCase):
    def test_small_answers_match_row_by_row_python(self):
        rng = random.Random(13)
        table = list(rows())
        for step in range(300):
            length = rng.choice([1024, 1024, 0, 1, rng.randrange(1025)])
            schema = Schema(FIELDS, length=length)
            self.assertEqual((schema.width, schema.length), (10, length))
            yes = [random_case(rng) for _ in range(rng.randrange(1, 5))]
            no = [random_case(rng) for _ in range(rng.randrange(3))]
            want = {
                key for key, row in table
                if key < length
                and any(matches(c, row) for c in yes)
                and not any(matches(c, row) for c in no)
            }
            rate = rng.choice([0, 0.05, 0.5, 0.95])
            have = {k for k in range(length) if rng.random() < rate}
            gaps = sorted(want - have)
            need = schema.require(*yes, exclude=no)
            self.assertIsInstance(need, Requirement)
            self.assertEqual(need.cardinality(), len(want))
            self.assertEqual({k for k in range(length) if k in need}, want)
            stock = Set(have, width=10, length=length)
            for inventory in (stock, ~~stock):
                got = need.coverage(inventory)
                self.assertIsInstance(got, Coverage)
                self.assertEqual(
                    (got.required, got.covered, got.missing, got.extra),
                    (len(want), len(want & have), len(gaps), len(have - want)),
                )
                limit = rng.randrange(50)
                self.assertEqual(need.first_missing(inventory, limit), gaps[:limit])
                self.assertEqual(need.missing(inventory, limit=len(gaps)), gaps)
                if gaps:
                    with self.assertRaises(OverflowError):
                        need.missing(inventory, limit=len(gaps) - 1)

    def test_rows_round_trip(self):
        schema = Schema(FIELDS)
        for key, row in rows():
            self.assertEqual(schema.key(row), key)
            self.assertEqual(schema.row(key), row)
            self.assertIs(type(schema.row(key)["v6"]), bool)
        with self.assertRaises(ValueError):
            schema.row(3 << 8)

    def test_counts_past_machine_integers(self):
        schema = Schema({"tenant": 128, "hash": 128, "shard": 8})
        need = schema.require({"tenant": [0, 2**128 - 1]}, {"hash": range(2**128 - 5, 2**128)})
        both = 2 * 5 * 256
        want = 2 * 2**136 + 2**128 * 5 * 256 - both
        self.assertEqual(need.cardinality(), want)
        got = need.first_missing(Set([0, 1, 3], width=264), 3)
        self.assertEqual(got, [2, 4, 5])
        report = need.coverage(Set([0, 1, 3], width=264))
        self.assertEqual((report.covered, report.missing), (3, want - 3))
        self.assertEqual(need.first_missing(Set([], width=264), 1), [0])

    def test_mistakes(self):
        schema = Schema(FIELDS)
        for error, case in [
            (ValueError, {"bsd": 1}),
            (ValueError, {"os": "bsd"}),
            (ValueError, {"n": 16}),
            (ValueError, {"n": 2**200}),
            (ValueError, {"n": -1}),
            (ValueError, {"n": range(0, 17)}),
            (ValueError, {"n": range(0, 2**128)}),
            (ValueError, {"n": range(0, 8, 2)}),
            (TypeError, {"n": True}),
            (TypeError, {"v6": 1}),
            (TypeError, {"os": range(2)}),
            (TypeError, {"n": 1.5}),
            (TypeError, ["n"]),
        ]:
            with self.subTest(case=case), self.assertRaises(error):
                schema.require(case)
        with self.assertRaises(ValueError):
            schema.require()
        self.assertEqual(schema.require({"n": range(9, 3)}).cardinality(), 0)
        with self.assertRaises(ValueError):
            schema.key({"os": "mac"})
        for error, fields in [(ValueError, {}), (ValueError, {"a": 0}), (ValueError, {"a": 129}),
                              (ValueError, {"a": []}), (TypeError, {"a": True}), (TypeError, {"a": "xy"})]:
            with self.subTest(fields=fields), self.assertRaises(error):
                Schema(fields)
        need = schema.require({})
        with self.assertRaises(ValueError):
            need.coverage(Set([1], width=11))
        with self.assertRaises(ValueError):
            need.first_missing(Set([1], width=10, length=9), 1)

    def test_clipped_symbolic_inventory(self):
        schema = Schema({"a": 32, "b": 32}, length=4_000_000)
        stock = Set.odd_parity(width=64, length=schema.length)
        need = schema.require({"b": 1})
        self.assertEqual(need.coverage(stock).covered, 1)
        none = schema.require({"a": range(1, 2**32), "b": 1})
        self.assertEqual(none.coverage(stock).missing, 0)
        self.assertEqual(need.coverage(stock), need.coverage(stock))

    def test_refuse_impossible_expansion(self):
        schema = Schema({str(i): 128 for i in range(8)})
        stock = Set(width=1024)
        with self.assertRaises(OverflowError):
            schema.require({}).missing(stock, limit=2**100)
        with self.assertRaises(OverflowError):
            schema.require({}).first_missing(stock, 2**100)
        with self.assertRaises(MemoryError):
            Schema({str(i): bool for i in range(1024)}).require(*([{}] * 1025))

    def test_exclusion_and_field_types(self):
        schema = Schema(FIELDS)
        with self.assertRaises(TypeError):
            schema.require({}, exclude={})
        self.assertEqual(schema.require({}, exclude=[{}]).cardinality(), 0)
        for field in ["os", "v6"]:
            for value in [-1, 1 << 200, 1.5]:
                with self.assertRaises(TypeError):
                    schema.require({field: value})

    def test_a_hard_rule_is_refused(self):
        schema = Schema({f"f{i}": 2 for i in range(48)})
        cases = [{f"f{i}": 1, f"f{i + 24}": 1} for i in range(24)]
        with self.assertRaisesRegex(MemoryError, "Use fewer cases"):
            schema.require(*cases)
        self.assertEqual(schema.require(*cases[:8]).cardinality(), 2**96 - 15**8 * 2**64)


if __name__ == "__main__":
    unittest.main()
