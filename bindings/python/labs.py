"""Two labs with identical one- and two-switch counts. Run with SultanSet installed."""
from sultanset import Schema, Set


def test_key(i, flip):
    base = sum(((i >> b) & 1) << (80 * b) for b in range(12))
    label = min(i, 4095 - i)
    triple = (0, 3, 5, 6)[label // 3] ^ flip if label < 12 else 0
    return base | (triple << 1)


def main():
    # Name three bits near the low end. Leave every other bit unconstrained.
    schema = Schema({**{f"word{i}": 128 for i in range(7)},
                     "upper": 124, "switches": 3, "last": bool})
    rule = schema.require({"switches": 7})
    for flip, lab in enumerate("AB"):
        keys = [test_key(i, flip) for i in range(4096)]
        log = Set(keys, width=schema.width)
        report = rule.coverage(log)
        first, = rule.first_missing(log, 1)
        assert report.required == 2**1021
        assert report.covered == 6 * flip == sum(x & 14 == 14 for x in keys)
        assert report.missing == report.required - report.covered
        assert first == 14 and first not in log
        print(f"Lab {lab}  covered {report.covered}  first missing {first}"
              f"  buffer bytes {log.retained_bytes}")


if __name__ == "__main__":
    main()
