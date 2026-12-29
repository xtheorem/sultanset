"""Local cross-reader and test-matrix acceptance check. Run with assertions enabled."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from sultanset import Builder, ImportRefused, Schema, Set


def exchange(executable, large):
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        stock = Set((k for k in range(4096) if k % 7 != 3), width=1024, length=4097)
        rule = Set.odd_parity(width=1024)
        stock.save(folder / "python-stock")
        rule.save(folder / "python-rule")
        subprocess.run([Path(executable).resolve(), tmp, *large], check=True)
        restored = Set.load(folder / "rust-stock")
        assert restored.length == 4097 and restored.width == 1024
        assert list(restored) == [k for k in range(4096) if k % 7 != 3]
        parity = Set.load(folder / "rust-rule")
        assert parity.cardinality() == 1 << 1023
        assert parity.first(8) == [i for i in range(16) if i.bit_count() % 2]
        print("bidirectional stock and parity passed")


def cases(path):
    # Qualify test names by binary. Skip doctests whose line numbers move.
    passed = set()
    suite = None
    text = Path(path).read_text(encoding="utf-8-sig").replace("\\", "/")
    assert "test result: FAILED" not in text and "Doc-tests" in text
    for line in text.splitlines():
        if "Doc-tests" in line:
            break
        if run := re.match(r"\s*Running (?:unittests )?(\S+\.rs) ", line):
            suite = run[1]
        if success := re.fullmatch(r"test (.+) \.\.\. ok", line):
            assert suite and (suite, success[1]) not in passed
            passed.add((suite, success[1]))
    assert passed
    return passed


def coverage(windows, linux):
    labels = ["Windows", "Linux"]
    logs = list(map(cases, [windows, linux]))
    tasks = sorted(set.union(*logs))
    schema = Schema({"host": labels, "case": 16})
    required = schema.require({"case": range(len(tasks))})
    pairs = {(os, i) for os in range(2) for i, task in enumerate(tasks) if task in logs[os]}
    expected = [(os << 16) + i for os in range(2) for i in range(len(tasks)) if (os, i) not in pairs]
    builder = Builder(width=schema.width, max_batch_bytes=3 * len(pairs))
    try:
        builder.update(range(len(pairs) + 1))
    except ImportRefused:
        pass
    else:
        raise AssertionError("expected refusal")
    assert not builder.finish()
    builder.update(schema.key({"host": labels[h], "case": i}) for h, i in pairs)
    stock = builder.finish()
    result = required.coverage(stock)
    assert result.covered == len(pairs) and result.missing == len(expected)
    assert result.required == 2 * len(tasks)
    assert required.first_missing(stock, 100) == expected[:100]
    print("platforms", list(map(len, logs)), "required", result.required, "missing", result.missing)
    for key in expected[:10]:
        print(labels[key >> 16], tasks[key & 65535])
    # Withhold a known subset and compare the first missing test by direct enumeration.
    keep = {key for key in stock if key % 11}
    altered = Set(keep, width=schema.width)
    gaps = sorted(set(expected).union(set(stock) - keep))
    assert required.first_missing(altered, 100) == gaps[:100]
    assert required.coverage(altered).missing == len(gaps)
    print("gaps after synthetic withholding", len(gaps))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable Python assertions")
    _, executable, win, linux, *large = sys.argv
    coverage(win, linux)
    exchange(executable, large)
