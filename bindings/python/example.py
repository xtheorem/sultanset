"""Run with the local wheel installed."""
from sultanset import Set

ids = Set([7, 2, 7], width=4, length=10)
assert list(ids) == [2, 7]
assert ids.count_below(7) == 1 and ids.select(1) == 7
assert ids.members(2, 7, limit=1) == [2]
assert ids.contains_many(bytes([7, 1, 7])) == [True, False, True]
assert ids.contains_integers([7, 1, 7]) == [True, False, True]
assert Set([7], width=4, length=10) < ids
assert len(~ids) == 8
wire = ids.to_sorted_bytes(limit=2)
assert Set.from_sorted_bytes(wire, width=4, length=10) == ids

rule = Set.odd_parity(width=1024)
assert rule.cardinality() == 1 << 1023
assert rule.first(4) == [1, 2, 4, 7]
wide = Set([1, 3, 1 << 1000], width=1024)
assert wide.intersection_count(rule) == 2
assert (wide & rule).first(2) == [1, 1 << 1000]

portable = Set([2, 7, 2**64 - 1], width=64)
bitmap = portable.to_roaring(max_members=100_000, max_bytes=1 << 20)
assert Set.from_roaring(bitmap, width=64, max_members=100_000, max_bytes=1 << 20) == portable
