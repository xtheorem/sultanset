"""Compare two test suites. Only --fetch accesses the network."""
import argparse
import csv
import hashlib
from pathlib import Path
from statistics import median
import sys
import tempfile
from time import perf_counter_ns
from urllib.request import urlopen
import zlib

from pyroaring import BitMap
from sultanset import Set

DIGESTS = {
    ("15.0", "test"): "8445f23ac8388e096be19d0262e14fceff856ff52093f2356dc89485f1a853db",
    ("15.1", "test"): "d876ee249aa28eaa76cfa6dfaa702847a8d13b062aa488d465d0395ee8137ed9",
    ("15.1", "zwj-sequences"): "9a76a03dcacfcd8f9bfe08c49c8d90b55182b977cbcc87a694e8a8193efb0e57",
    ("16.0", "test"): "24f0c534e86cf142e2496953e8f0e46a3e702392911eddcd29c6cced85139697",
    ("16.0", "zwj-sequences"): "9423ec235474356f970a696506737e2d5d65453a67f45df66b8bbe920c3fab83",
}
WIDTH = 210


def read(folder, version, name, fetch):
    path = folder / f"{version}-emoji-{name}.txt"
    if not path.exists() and fetch:
        url = f"https://www.unicode.org/Public/emoji/{version}/emoji-{name}.txt"
        with urlopen(url, timeout=30) as response:
            data = response.read()
        verify(data, version, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as stream:
            stream.write(data)
    data = path.read_bytes()
    verify(data, version, name)
    rows = []
    for line in data.decode("utf8").splitlines():
        fields = line.partition("#")[0].split(";")
        if len(fields) > 1 and fields[1].strip() in ("fully-qualified", "RGI_Emoji_ZWJ_Sequence"):
            rows.append(tuple(int(t, 16) for t in fields[0].split()))
    if not rows or len(set(rows)) != len(rows):
        raise ValueError(path)
    return rows


def verify(data, version, name):
    if hashlib.sha256(data).hexdigest() != DIGESTS[version, name]:
        raise ValueError(f"unexpected input {version} {name}")


def encode(row):
    if not 1 <= len(row) <= 10 or not all(0 <= x <= 0x10ffff for x in row):
        raise ValueError(row)
    # Add one so zero padding sorts a prefix before all its extensions.
    return sum((x + 1) << (21 * (9 - i)) for i, x in enumerate(row))


def raw(keys):
    return b"".join(x.to_bytes(27, "big") for x in keys)


def utf8(keys):
    # These inventories have no U+0000. One NUL delimits each sequence.
    rows = []
    for x in keys:
        digits = [(x >> shift) & 0x1fffff for shift in range(189, -1, -21)]
        row = "".join(chr(d - 1) for d in digits if d)
        if "\0" in row or encode(tuple(map(ord, row))) != x:
            raise ValueError("invalid sequence")
        rows.append(row.encode() + b"\0")
    return b"".join(rows)


def build(mode, old, new):
    if mode == "hash":
        return set(old), set(new), None
    if mode == "dictionary":
        keys = sorted(set(old).union(new))
        ids = {x: i for i, x in enumerate(keys)}
        return BitMap(map(ids.get, old)), BitMap(map(ids.get, new)), keys
    return Set(old, width=WIDTH), Set(new, width=WIDTH), None


def query(state):
    old, new, keys = state
    gap = new - old
    if keys is not None:
        return [keys[i] for i in gap]
    return sorted(gap) if isinstance(gap, set) else list(gap)


def deltas(keys):
    previous = 0
    stream = bytearray()
    for key in keys:
        value = key - previous
        while value >= 128:
            stream.append(128 | (value & 127))
            value >>= 7
        stream.append(value)
        previous = key
    recovered = []
    partial = shift = 0
    for octet in stream:
        partial |= (octet & 127) << shift
        if octet & 128:
            shift += 7
        else:
            recovered.append(partial + (recovered[-1] if recovered else 0))
            partial = shift = 0
    if shift or recovered != keys:
        raise ValueError("delta round trip")
    return bytes(stream)


def transfers(state):
    old, new, keys = state
    if keys is not None:
        chunks = [raw(keys), old.serialize(), new.serialize()]
        if BitMap.deserialize(chunks[2]) != new or BitMap.deserialize(chunks[1]) != old:
            raise ValueError("bitmap round trip")
    elif isinstance(old, set):
        chunks = [raw(sorted(s)) for s in (old, new)]
    else:
        chunks = []
        with tempfile.TemporaryDirectory() as root:
            for i, stock in enumerate((old, new)):
                path = Path(root) / str(i)
                stock.save(path)
                if list(Set.load(path)) != list(stock):
                    raise ValueError("snapshot round trip")
                chunks.append(path.read_bytes())
    text_chunks = ([utf8(keys), *chunks[1:]] if keys is not None else
                   [utf8(sorted(s)) for s in (old, new)] if isinstance(old, set) else [])
    def compressed(parts):
        return sum(len(zlib.compress(b, 9)) for b in parts)
    diff = ([deltas(keys), *chunks[1:]] if keys is not None else
            [deltas(sorted(s)) for s in (old, new)] if isinstance(old, set) else [])
    return (sum(map(len, chunks)), compressed(chunks),
            compressed(text_chunks) if text_chunks else "", compressed(diff) if diff else "")


def trial(version, old_rows, new_rows, writer):
    old, new = [list(map(encode, rows)) for rows in (old_rows, new_rows)]
    expected = list(map(encode, sorted(set(new_rows) - set(old_rows))))
    modes = ["hash", "dictionary", "sultan"]
    samples = {mode: [] for mode in modes}
    for mode in modes:
        state = build(mode, old, new)
        if query(state) != expected:
            raise ValueError(mode)
        for stock, rows in zip(state[:2], (old_rows, new_rows)):
            actual = ([state[2][i] for i in stock] if state[2] is not None
                      else sorted(stock) if mode == "hash" else list(stock))
            if actual != list(map(encode, sorted(rows))):
                raise ValueError("order or identity mismatch")
    for round_id in range(30):
        for mode in modes:
            start = perf_counter_ns()
            state = build(mode, old, new)
            ready = perf_counter_ns()
            result = query(state)
            finish = perf_counter_ns()
            if result != expected:
                raise ValueError(mode)
            samples[mode].append((ready - start, finish - ready, finish - start))
            del state, result
        modes.append(modes.pop(0))
    for mode in modes:
        state = build(mode, old, new)
        sizes = transfers(state)
        layout = "/".join(s.layout for s in state[:2]) if mode == "sultan" else ""
        writer.writerow([version, len(old), len(new), len(expected), mode, layout,
                         *map(median, zip(*samples[mode])), *sizes])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--fetch", action="store_true")
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("upgrade old new added engine layouts build_ns gap_ns total_ns "
                     "bytes zlib_bytes utf8_zlib_bytes delta_zlib_bytes").split())
    last = "15.0"
    old = read(args.folder, last, "test", args.fetch)
    for version in ["15.1", "16.0"]:
        new = read(args.folder, version, "test", args.fetch)
        zwj = read(args.folder, version, "zwj-sequences", args.fetch)
        if set(zwj) != {row for row in new if 0x200d in row}:
            raise ValueError("joiner sequences disagree")
        trial(last + "-" + version, old, new, writer)
        last, old = version, new


if __name__ == "__main__":
    main()
