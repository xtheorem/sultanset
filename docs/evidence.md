# How to evaluate SultanSet 0.2.0

Use the [tour](guides/tour.md) for the first two sets. These examples
are synthetic. The design prioritizes a useful library, adaptive construction,
an API that starts with the logical set, and caller control of maintenance.

## Selection

The [matched-inventory study](../mra/experiments/EXPERIMENT_2026-12-29_matched-inventories.md)
explains the construction and the limits of the comparison.
The default search compares feasible logical buffer sizes. It can decline
candidates under limits. Inspect the [offers](guides/choosing-sultanset.md)
to see what was priced. A zero gap between offers cannot certify that an
untried mask would lose. Logical buffer counts exclude scratch, allocator
overhead and framing. Run the [paired logs](../experiments/structure/matched.py)
with the installed Python binding to check the 4,096-row example and the
203 constructed partitions. Only fifteen switches vary in the paired logs.
These are regression cases, not estimates of general performance.

After construction, [maintenance](guides/evolution.md) is explicit or
opt-in. This gives control over retuning. Allocators, input size and
scheduling can still affect latency. Use a fixed buffer for bounded slots.
The [store guide](guides/store.md) specifies separate persistence limits.

## Ten million keys

The [snapshot replay](../experiments/structure/snapshot_size.py) takes
consecutive unsigned 128-byte big-endian blocks from SHAKE256 over a
32-byte seed. The set contains the distinct draws from the full 1,024-bit
domain. The script imports packed keys, saves a temporary snapshot,
loads it again and checks both cardinalities and the intersection count.
It prints a fresh seed by default. To reproduce the [tour](guides/tour.md#4-ten-million-giants),
use the commands below with an installed extension.

```sh
python -I -B experiments/structure/snapshot_size.py --seed b510dbc121651acd583c6213c2cb95017fd4265f22ad6ce88824453a6235c1db
python -I -B experiments/structure/snapshot_size.py --draws 10000000 --seed b510dbc121651acd583c6213c2cb95017fd4265f22ad6ce88824453a6235c1db
```

Start small. The second command needs several GiB of free memory and
at least 1.3 GB of temporary disk space. It materializes the input and
eventually holds two inventories. On Windows x64 with CPython 3.13.18
and the 0.2.0 candidate, all ten million draws were distinct. Raw
keys used 1,280,000,000 bytes. The snapshot was 1,267,587,306 bytes
including framing and checksum. These are logical byte lengths. The
experiment makes no claim about elapsed time, peak RAM or allocated
filesystem blocks.

For a contrasting synthetic case, run
`python -I -B experiments/structure/lab_logs.py`. It distributes rare
switches among different rows and checks reconstruction using a
specialized decoder. Its payload length excludes the decoder and
indexing, so it cannot be compared directly to a complete snapshot.

## Intersection counts

See the [default](../experiments/prepared32/baseline-census.csv) and
[SIMD](../experiments/prepared32/dispatch-census.csv) runs on 80 pairs
of postings over the unsigned 32-bit domain. With both indexes already
built, Prepared32 beat ordinary CRoaring on 65 and 71 pairs respectively.
On eight irregular sparse pairs in the [later challenge](../experiments/qualification/README.md#competitive-replays),
the default build lost all eight. Include build costs for a new workload.
See the [scope and controls](guides/choosing-sultanset.md#repeated-32-bit-counts).

## Costs that moved

- [Coverage](guides/coverage.md) got faster for fragmented bitmap counts.
  The same change slowed pinned-byte counts on packed lists by factors
  of 1.76 and 1.99 in [two shared-host rounds](../experiments/coverage/m27_release_review.csv).
- In the [Unicode task](../experiments/acceptance/emoji.md), building two
  inventories and returning the ordered additions favored Python sets.
  Two independently compressed gap lists beat two snapshots on transfer
  bytes in both upgrades. Their framing and decode costs differ.

## Release scope

The [source guide](../RELEASE.md) gives build requirements and format
limits. The wheel validation matrix covers CPython 3.11 through 3.14 on
Windows x64, Linux x64 and ARM64 and macOS ARM64. Wheel tags alone do
not demonstrate operation on the earliest supported systems. Review
[security assumptions](../SECURITY.md) before loading data.
