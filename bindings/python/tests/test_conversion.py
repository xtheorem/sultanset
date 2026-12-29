"""Checks for the integer conversion shortcuts in batches of keys.

Expected values come from Python integers, sets and int.to_bytes in this file.
A batch remembers what the last plain ints looked like: thirty-two small or
wide ones in a row skip a size comparison, and a wide int that matches the one
before above its low sixteen bytes is rebuilt from that neighbour. A built-in
list or tuple is read in place. None of this may change an answer, an error or
the order of errors, so every case here states behavior the 0.2.0 build had.

    python -m unittest discover -s bindings/python/tests -p "test_conversion.py" -v
"""
import itertools
import operator
import random
import unittest

from sultanset import Set

OUTSIDE = "below the declared length"
NEGATIVE = "negative"
# Past the run that settles a guess, and short of it.
RUNS = (1, 2, 3, 31, 32, 33, 40)
WIDE = (129, 130, 136, 137, 200, 255, 256, 1000, 1024)


def pack(values, width):
    size = (width + 7) // 8
    return b"".join(value.to_bytes(size, "big") for value in values)


def sources(keys):
    yield "list", list(keys)
    yield "tuple", tuple(keys)
    yield "generator", (k for k in keys)


class Batches(unittest.TestCase):
    def check(self, keys, probes, label, **domain):
        model = set(keys)
        ordered = sorted(model)
        expected = [p in model for p in probes]
        for (name, source), (_, asked) in zip(sources(keys), sources(probes)):
            with self.subTest(label=label, source=name, **domain):
                s = Set(source, **domain)
                self.assertEqual(s.to_sorted_bytes(limit=len(ordered)), pack(ordered, domain["width"]))
                self.assertEqual(s.contains_integers(asked), expected)
        self.assertEqual([p in s for p in probes[:64]], expected[:64], label)

    def test_runs_of_small_and_wide_keys(self):
        rng = random.Random(9_001)
        for width in WIDE:
            small = lambda: rng.getrandbits(rng.choice((1, 20, 64, 127, 128)))
            wide = lambda: rng.getrandbits(width) | 1 << 128
            for first, second in itertools.product(RUNS, RUNS):
                keys = []
                for _ in range(3):
                    keys += [small() for _ in range(first)] + [wide() for _ in range(second)]
                probes = keys[::2] + [small() for _ in range(40)] + [wide() for _ in range(40)]
                rng.shuffle(probes)
                self.check(keys, probes, (first, second), width=width)

    def test_neighbours_above_the_low_sixteen_bytes(self):
        rng = random.Random(9_002)
        for width in WIDE:
            for runs in ((40, 40), (3, 2, 1, 40), (33, 1, 33), (2, 2, 2, 2, 2, 2)):
                keys = []
                for run in runs:
                    base = rng.getrandbits(width) >> 128 << 128
                    keys += [base | rng.getrandbits(rng.choice((1, 16, 64, 128))) for _ in range(run)]
                    # The next key differs just past the sixteen bytes.
                    keys += [keys[-1] ^ 1 << 128 if width > 129 else 0, base, base | (1 << 128) - 1]
                    keys += [rng.getrandbits(100), base | 5]
                probes = keys + [k ^ 1 for k in keys] + [k ^ 1 << 127 for k in keys]
                self.check(keys, probes, runs, width=width)

    def test_neighbours_at_the_end_of_a_clipped_domain(self):
        for width in WIDE:
            base = (1 << width - 1) >> 128 << 128
            for length in (base + 1_000, base + (1 << 128) - 1, (1 << width) - 1):
                domain = dict(width=width, length=length)
                keys = [length - 1 - i for i in range(50)]
                self.check(keys, keys + [length - 60], "end", **domain)
                for bad, message in ((length, OUTSIDE), (length + 7, OUTSIDE), (1 << width, OUTSIDE),
                                     (1 << 2000, OUTSIDE), (-1, NEGATIVE), (-(1 << 300), NEGATIVE)):
                    for _, source in sources(keys + [bad] + keys):
                        with self.subTest(bad=bad, **domain), self.assertRaisesRegex(ValueError, message):
                            Set(source, **domain)
                    with self.subTest(bad=bad, **domain), self.assertRaisesRegex(ValueError, message):
                        Set(keys, **domain).contains_integers(keys + [bad])

    def test_a_settled_run_still_names_the_first_bad_key(self):
        for width in (64, 128, 136, 1024):
            full = 1 << width
            runs = {"small": list(range(50)), "wide": [full - 1 - i for i in range(50)]}
            for name, good in runs.items():
                s = Set(good, width=width)
                cases = [(-1, ValueError, NEGATIVE), (full, ValueError, OUTSIDE), (1 << 3000, ValueError, OUTSIDE),
                         (True, TypeError, "bool"), (1.0, TypeError, ""), ("1", TypeError, ""), (None, TypeError, "")]
                for bad, error, message in cases:
                    for other, _, _ in cases:
                        keys = good + [bad, other] + good
                        with self.subTest(width=width, run=name, bad=bad, then=other):
                            with self.assertRaisesRegex(error, message):
                                Set(keys, width=width)
                            with self.assertRaisesRegex(error, message):
                                Set(tuple(keys), width=width)
                            with self.assertRaisesRegex(error, message):
                                s.contains_integers(keys)
                    source = iter(good + [bad, 3, 4])
                    with self.assertRaises(error):
                        s.contains_integers(source)
                    self.assertEqual(list(source), [3, 4], (width, name, bad))

    def test_other_integers_between_plain_ones(self):
        class Tagged(int):
            def __index__(self):
                raise AssertionError("int subclasses should be read by value")

        class Indexed:
            def __init__(self, value):
                self.value = value

            def __index__(self):
                return self.value

        rng = random.Random(9_003)
        for width in (32, 64, 128, 1024):
            base = rng.getrandbits(width) >> 16 << 16
            values = [base | rng.getrandbits(16) for _ in range(120)]
            wrap = (int, Tagged, Indexed)
            keys = [wrap[i % 7 % 3](v) for i, v in enumerate(values)]
            s = Set(keys, width=width)
            self.assertEqual(list(s), sorted(set(values)), width)
            self.assertEqual(s.contains_integers(keys), [True] * len(keys), width)
            self.assertEqual(s.contains_integers([wrap[i % 3](v ^ 1 << 9) for i, v in enumerate(values)]),
                             [v ^ 1 << 9 in set(values) for v in values], width)


class EditedInput(unittest.TestCase):
    """A list edited by one of its own keys is read as iter(list) reads it."""

    def edits(self):
        def grow(keys, at):
            keys.extend([7, 8, 9] if len(keys) < 5_000 else [])

        def shrink(keys, at):
            del keys[at + 2:]

        def clear(keys, at):
            keys.clear()

        def replace(keys, at):
            keys[at + 1:] = [11, 12]

        def insert(keys, at):
            # An insertion before the current key visits it again. Inserting
            # on every visit would make Python's reference loop infinite.
            if keys[0] != 13:
                keys.insert(0, 13)

        return grow, shrink, clear, replace, insert

    def build(self, edit, size, position):
        class Editing:
            def __init__(self, keys, at):
                self.keys, self.at = keys, at

            def __index__(self):
                edit(self.keys, self.at)
                return 5

        keys = list(range(20, 20 + size))
        keys[position] = Editing(keys, position)
        return keys

    def test_edits_from_a_key(self):
        for edit in self.edits():
            for size in (1, 2, 6, 5_000):
                for position in sorted({0, size // 2, size - 1}):
                    expected = [operator.index(k) for k in self.build(edit, size, position)]
                    label = (edit.__name__, size, position)
                    for width in (16, 64, 1024):
                        with self.subTest(label=label, width=width):
                            s = Set(self.build(edit, size, position), width=width)
                            self.assertEqual(list(s), sorted(set(expected)))
                            hits = s.contains_integers(self.build(edit, size, position))
                            self.assertEqual(hits, [True] * len(expected))
                            other = Set([5, 8, 21], width=width)
                            hits = other.contains_integers(self.build(edit, size, position))
                            self.assertEqual(hits, [k in (5, 8, 21) for k in expected])


if __name__ == "__main__":
    unittest.main()
