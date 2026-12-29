"""Use local maintenance during edits and choose a new domain after restoring."""
from pathlib import Path
from tempfile import TemporaryDirectory

from sultanset import MutableSet, Set


def main():
    edits = MutableSet(range(6000), width=32)
    edits.add(2**32 - 1)
    assert edits.explain()["conversions"] == 0
    converted = edits.optimize(max_bytes=8192)
    assert converted == 1
    print("After local maintenance", edits.explain())

    packed = edits.freeze(limit=6001)
    edits.discard(0)
    assert 0 in packed and 0 not in edits
    with TemporaryDirectory() as folder:
        path = Path(folder) / "ids.ssnp"
        packed.save(path)
        with Set.open(path) as view:
            assert 0 in view
        restored = Set.load(path)
        assert restored.layout == "packed"

    wide = restored.widen(128, max_bytes=4 << 20)
    assert 2**32 - 1 in wide and 2**32 not in wide
    tuned = wide.optimize(max_bytes=4 << 20)
    print("After widening and global optimization", tuned.explain())

    live = MutableSet(tuned, width=128, optimization="auto", max_conversion_bytes=8192)
    live.add(1 << 100)
    assert len(live) == 6002 and 1 << 100 not in tuned


if __name__ == "__main__":
    main()
