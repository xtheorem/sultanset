"""Local paper illustration. Run with CPython and the SultanSet 0.2.0 candidate.
No external data. No timing claims. No file format is proposed.
"""
from sultanset import Set

FLAGS = tuple(range(0, 960, 80))
RARE = tuple(bit for bit in range(1024) if bit not in FLAGS)
BASE = [sum(((i >> j) & 1) << bit for j, bit in enumerate(FLAGS))
        for i in range(4096)]


def inventory(assignments):
    # Recipient 0 means the extra row, 1..4095 refer to base rows 0..4094.
    # Base row 4095 stays untouched. The extra row has a unique marker.
    rows = [BASE[-1] | (1 << RARE[0]), *BASE]
    for col, row in zip(RARE[1:], assignments, strict=True):
        assert 0 <= row < 4096
        rows[row] |= 1 << col
    return sorted(rows)


def encode(keys):
    # Reconstruct recipient labels from the unordered members alone.
    assert len(keys) == len(set(keys)) == 4097
    fields = 0
    for x in keys:
        label = 0 if x >> RARE[0] & 1 else 1 + sum(
            ((x >> bit) & 1) << j for j, bit in enumerate(FLAGS))
        for j, col in enumerate(RARE[1:]):
            if x >> col & 1:
                assert label < 4096
                fields |= label << (12 * j)
    return fields.to_bytes(1517, "little")


def decode(payload):
    fields = int.from_bytes(payload, "little")
    return inventory([(fields >> (12 * j)) & 4095 for j in range(1011)])


def test(r):
    choices = [0 if r == 1 else 2 + j % (r - 1) for j in range(1011)]
    keys = inventory(choices)
    payload = encode(keys)
    assert decode(payload) == keys
    counts = [sum((key >> k) & 1 for key in keys) for k in range(1024)]
    assert counts == [2049 if k in FLAGS else 1 for k in range(1024)]
    assert len({x for x in keys if x & sum(1 << k for k in RARE)}) == r
    s = Set(keys, width=1024)
    assert list(s) == keys
    assert s.to_sorted_bytes(limit=4097) == b"".join(x.to_bytes(128, "big") for x in keys)
    rule = Set.odd_parity(width=1024)
    hits = s.intersection_count(rule)
    assert hits == sum(x.bit_count() % 2 for x in keys)
    missing = rule - s
    assert missing.cardinality() == (1 << 1023) - hits
    expected = [x for x in range(100) if x.bit_count() % 2 and x not in keys][:5]
    assert missing.first(5) == expected
    print(r, s.layout, s.retained_bytes, 1408 + 128*r, len(payload), hits, expected)


if __name__ == "__main__":
    print("exception_rows layout retained_bytes model_bytes payload_bytes parity_hits first_missing")
    for r in (1, 2, 4, 16, 64, 256, 512, 1012):
        test(r)
