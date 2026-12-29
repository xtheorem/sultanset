"""Run alone or pass a new snapshot produced by the Rust inspect example."""
from pathlib import Path
import sys
import tempfile

from sultanset import Set


def main(rust_file: Path | None = None) -> None:
    stock = Set([*reversed(range(0, 3 * 4096, 3)), 0, 3], width=1024)
    compact = stock.optimize(max_bytes=4 << 20)
    lookup = compact.optimize(for_="membership", max_bytes=4 << 20)
    expected = list(range(0, 3 * 4096, 3))
    for inventory in (stock, compact, lookup):
        info = inventory.explain()
        print(info["layout"], info["retained_bytes"], "retained bytes",
              info["packed_bytes"], "packed bytes")
        assert list(inventory) == expected
        assert inventory.range_count(30, 60) == 10
        assert 57 in inventory and 58 not in inventory
    assert lookup.intersection_count(Set.bit(1023, width=1024)) == 2048

    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "ids.ssnp"
        compact.save(path)
        if rust_file is not None:
            assert path.read_bytes() == rust_file.read_bytes()
            path = rust_file
        with Set.open(path) as view:
            print(view.encoded_bytes, "encoded bytes", view.index_bytes, "index bytes")
            assert view.cardinality() == 4096
            assert 57 in view and view.select(19) == 57
            assert view.count_below(58) == 20
            assert view.range_count(30, 60) == 10
            assert view.contains_integers(range(12288)) == [i % 3 == 0 for i in range(12288)]
        assert view.closed


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else None)
