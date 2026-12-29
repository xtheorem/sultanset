---
title: How SultanSet represents and maintains exact sets
type: architecture
system: sultanset
status: active
date: 2026-12-29
description: Explains which type owns a set, how layouts are chosen, what operations cost and when storage can change.
tags:
  - representation
  - performance
  - storage
---

# How SultanSet represents and maintains exact sets

A SultanSet value has three parts: a **domain** of possible addresses,
an exact **membership** and a **representation** of that membership.
Changing the representation never changes an answer. It can change
memory, latency and which operations are cheap.

This guide describes version 0.2.0. Code and tests are authoritative
for current behavior. For tasks and complete examples, start with the
[Rust guide](../../docs/guides/rust.md), [Python guide](../../bindings/python/README.md)
or [store guide](../../docs/guides/store.md).

## Four ideas behind the design

1. **Optimize the caller's whole job.** A tiny encoding is no help if
   building, converting or querying it costs more than it saves. Known
   algorithms are welcome, and packed keys are a good answer when the
   input has little structure.
2. **Look for structure, then check every key.** Sampling can suggest
   a layout. It never decides membership. Selection happens at import,
   where the whole input is available and the caller expects to pay.
3. **Describe the set first and tune second.** The ordinary path needs a
   domain and some keys or a rule. Budgets, forced layouts, borrowed
   buffers and worker limits are there when a caller needs them.
4. **Let the caller schedule maintenance.** Only the application knows
   when it has spare time and memory. After construction, retuning and
   compaction require an explicit call or an opt-in policy.

## The domain is part of the set

A [`Domain`](../../crates/sultanset/src/domain.rs) has a width of 1 to
1,024 bits and a length L. Its addresses are the integers in `[0, L)`.
By default L is 2^width. Keys are unsigned, big-endian and
`ceil(width / 8)` bytes long, with unused high bits set to zero.
Bit 0 is the most significant live bit.

- **Compatibility.** Binary operations require equal width and length.
  Matching byte lengths are not enough.
- **Complement** is relative to L. The same members in a longer domain
  have a different complement.
- **Out of range is an error.** A lookup outside the domain reports the
  mistake instead of returning false.
- **Widening** zero-extends a finite list and selects a layout again.
  Rules and complements are refused, because rebuilding one at a larger
  width can admit addresses the original never contained.

**Cardinality** is exact. The full 1,024-bit domain has 2^1024 members, a
number that needs 1,025 bits, so general sets return an arbitrary-precision
[`Count`](../../crates/sultanset/src/count.rs). Converting it to a machine
integer can fail. Python's `len()` has a similar limit, so use
`cardinality()` for large sets.

**Rank** counts members strictly below an endpoint. L is a valid endpoint
even though it is not a valid key. **Select** is zero-based and follows
numeric order. For a member `x`, `select(rank(x))` returns `x`.

## Who owns what

| Type | Ownership and mutation | Use it for |
|---|---|---|
| [`AdaptiveSet`](../../crates/sultanset/src/adaptive.rs) | Immutable. Clones share storage. | A finite inventory built once and queried |
| [`Set`](../../crates/sultanset/src/lib.rs) | Owns its key list. Clones copy that list and share an immutable diagram. | Rules, algebra and edited lists |
| [`MutableSet`](../../crates/sultanset/src/evolving.rs) | Owns a directory of editable regions. | Point edits on clustered keys |
| [`FixedSet`](../../crates/sultanset/src/fixed.rs), [`IndexedFixedSet`](../../crates/sultanset/src/indexed_fixed.rs), [`RegionalFixedSet`](../../crates/sultanset/src/regional_fixed.rs) | Own or borrow buffers of fixed capacity. | A known maximum number of live keys |
| [`Prepared32`](../../crates/sultanset/src/prepared32.rs) | A separate read-only index over the full 32-bit domain. | Repeated intersection counts |
| [`Store`](../../crates/sultanset-store/src/lib.rs) | Exclusive handle to a local SQLite database. | Explicit keys edited on disk |

These are the Rust names. Python's `Set` is immutable and covers the first
two rows. Its `FixedSet` takes a `layout` argument. `Prepared32` and the
store are Rust-only.

Watch for copies at the boundaries. Strict sorted import takes over the
caller's vector, and `into_adaptive` reuses a packed list's allocation.
`to_packed`, `widen` and algebra on two `AdaptiveSet` values produce
full-width keys. The result can be much larger than its compressed inputs.

## Layouts and how one is chosen

A general `Set` stores an optional decision diagram, a polarity and a
sorted list of exceptions. Complementing flips the polarity. Editing a
rule adds or removes an exception and keeps the rule intact.

`AdaptiveSet` chooses among layouts for finite lists. Here n is the number
of members and S the key length in bytes.

| Layout | Stores | Point lookup |
|---|---|---|
| Packed | n × S key bytes | Binary search |
| Projected | One template and the span of varying bits per key | Check fixed bits, then binary search |
| Masked list | A template, a bit mask and the gathered bits | Gather bits, then binary search |
| Dense | A template, a mask and one bit per combination of varying bits | Gather bits, then one probe |
| Masked or dense with exceptions | Either form above plus full-width outliers | Also search the exceptions |
| Regional (opt-in) | Up to 64 prefix regions of suffixes, strides or bitmaps | Find the region, then search or probe it |

[Selection](../../crates/sultanset/src/adaptive/selection.rs) prices six
offers by default and builds the smallest one that fits the budget. Regional
search adds a seventh. The price is **logical buffer bytes**, including
templates, gather steps, directories and exceptions. Ties go to the earlier
offer, starting with packed. If the chosen layout cannot be allocated,
automatic import keeps the packed keys. A forced layout succeeds or returns
an error.

Use `try_import` to see each offer and why it was declined. On refusal it
also hands back the original buffer.

## What operations cost

**Space during import.** `max_bytes` covers the *capacity* of the input
buffer plus the new buffers held beside it. Sorting, search scratch,
headers and allocator overhead are extra. `retained_bytes` counts buffer
capacity after construction. Neither figure is process memory.

**Lookups.** Smaller is not always faster. `optimize(Goal::Membership)` can
spend more space on a bitmap and declines when its limits suggest a poor
trade. Measure the conversion along with the lookups that will use it.

**Rank and select.** Packed keys use binary search for rank and direct
indexing for select. A bitmap has no stored rank index, so rank and select
count its words from the nearer end. Diagram costs depend on bit order.
Orders other than numeric can need many passes over the graph.

**Edits.** A packed insertion or removal can move every later key. A
`MutableSet` edit stays within one window of up to 65,536 addresses.
Each occupied window also needs a directory entry with its own prefix, so
scattered wide keys can cost more there than in a packed list.

**Algebra.** Counting a finite list against a rule tests the listed members
and never enumerates the rule. Combining two diagrams is limited to one
million result nodes and one million distinct unresolved pairs. The second
limit can be reached even when the result is small. Neither limit bounds
total memory.

## When storage can change

| Event | Default behavior | Caller's control |
|---|---|---|
| Import into `AdaptiveSet` | Select a layout | Force one, limit the search or set a budget |
| Query an immutable set | Layout stays put | Request a separate optimized value |
| Delete from `MutableSet` | Keep list capacity until the region empties | `compact`, or opt into deletion-time trimming |
| Change density in `MutableSet` | Keep each region's current form | `optimize`, or the experimental automatic mode |
| Count a batch of intersections | Run serially without building an index | Request workers or `Prepared32` reuse |
| Sort a large unsorted import of 128-byte keys | Use up to 16 threads, including the caller | Cap the workers at one |

A full mutable window needs 8,192 bytes as a bitmap or two bytes per member
as a list, so the forms tie at 4,096 members. Automatic mode waits for a
clearer win and enough edits before converting. This avoids switching back
and forth near the tie.

Maintenance budgets cover replacement buffers. `compact` and `optimize`
still scan regions synchronously, so a small budget does not guarantee a
short call. A returned maintenance error leaves membership intact and
can leave earlier maintenance in effect. Some allocations, including
directory insertion in [MutableSet](../../crates/sultanset/src/evolving.rs),
use the standard allocator without a recoverable error path. A memory
budget cannot guarantee recovery from process-wide memory exhaustion.

### Fixed capacity

With capacity C and key length S, fixed sets reserve their storage up front.
Their Rust operations do not allocate or start workers after construction.

| Type | Buffer bytes | Work moved by an edit |
|---|---|---|
| `FixedSet` | C × S | Up to (C − 1) × S key bytes |
| `IndexedFixedSet` | C × (S + 4) | Up to 4 × (C − 1) bytes of slot numbers |
| `RegionalFixedSet` | C × S plus `workspace_words(C)` × 4 | Usually one block of up to 256 slot numbers. Splits and merges touch neighbors and the directory. |

A full set still accepts a duplicate and refuses a new key. These are bounds
on storage and movement. Page faults, scheduling and the Python runtime can
still affect latency. SultanSet makes no real-time guarantee.

## What persists

| Form | Preserves | Leaves out |
|---|---|---|
| Sorted key bytes | Members in numeric order | Domain, framing and checksum |
| [Snapshot](../../crates/sultanset/src/snapshot.rs) | Domain, membership and any symbolic form with its bit order | Adaptive layout and maintenance policy |
| [Disk store](../../crates/sultanset-store/src/lib.rs) | Domain, explicit members, count and commit generation | Rules and in-memory layouts |

**Snapshots** are single values for transfer or reopening. A finite snapshot
loads as packed keys, ready for a fresh selection if one is worthwhile.
Saving refuses an existing path and syncs the file. An interrupted write can
leave a partial file, and the directory is not synced.

**The store** groups keys into blocks of 4,096 addresses. A block holds
sorted offsets below 256 members and a bitmap from there up. Edits are
visible on the handle at once. `sync` commits them with the count and
generation, and dropping the handle abandons them. A read that moves to
another block may first write a dirty one inside the open transaction, so
reads can incur write I/O without committing anything.

Both formats are experimental, so keep the source data. Their CRC-32
checksums detect accidental damage and do not authenticate a file. See the
[store contract](../../crates/sultanset-store/README.md) for paths, recovery
and platform limits on durability.

## Pitfalls with regression tests

| Easy mistake | What happens | Test |
|---|---|---|
| Reading a zero gap as a global optimum | It covers only the offers that were priced. These inputs defeated earlier searches. | `smallest_offer_is_not_the_smallest_mask` in [selection.rs](../../crates/sultanset/tests/selection.rs) |
| Predicting a layout from pairwise bit counts | Logs with equal pair counts can need different masks and sizes. | `equal_pair_counts_get_their_own_masks` in [m16_selection.rs](../../crates/sultanset/tests/m16_selection.rs) |
| Budgeting from input length | Spare capacity counts too. One byte short can leave the keys packed. | `limits_cover_the_live_input` in [adaptive.rs](../../crates/sultanset/tests/adaptive.rs) |
| Expecting the membership goal to build a bitmap | It declines for tiny or very sparse sets. | `membership_counterexamples_refuse_blowups_and_regressions` in [m20_optimize.rs](../../crates/sultanset/tests/m20_optimize.rs) |
| Judging diagram work by result size | A 32-member result succeeds. A wider version of the same query hits the pair limit. | `reachable_pair_limit_is_distinct_from_result_size` in [resources.rs](../../crates/sultanset/tests/resources.rs) |
| Combining sets with the same key length | Different widths or lengths are refused. | `mismatched_domains_are_refused` in [api_contract.rs](../../crates/sultanset/tests/api_contract.rs) |
| Swapping widening and complement | The order changes the answer. | `a_widened_complement_is_not_the_complement_of_the_widened_list` in [m21_widen.rs](../../crates/sultanset/tests/m21_widen.rs) |
| Expecting deletion to release memory | Capacity stays until compaction or the region empties. | `nonempty_sparse_region_reuses_capacity_until_explicit_compaction` in [m21_rollback.rs](../../crates/sultanset/tests/m21_rollback.rs) |
| Treating `clear` or removal as erasure | Old bytes can remain in the buffer. They are no longer members. | `departed_keys_and_stale_buffer_bytes_are_not_members` in [m22_fixed.rs](../../crates/sultanset/tests/m22_fixed.rs) |
| Assuming an edit in SQLite's write-ahead log is committed | Without `sync`, reopening after a crash shows the previous generation. | `uncommitted_spill_is_invisible` in [recovery.rs](../../crates/sultanset-store/tests/recovery.rs) |
| Acting on scan callbacks before the scan succeeds | Damage near the end can invalidate events already delivered. | `changes_before_a_bad_tail_or_final_recount_are_provisional` in [failures.rs](../../crates/sultanset-store/src/failures.rs) |

## Before changing this design

- Check answers against an independent model on a small domain. Include
  clipped lengths, unused high bits, an empty set and both endpoints.
- Test refusal as well as success. State what survives a failed allocation
  or batch.
- Keep new maintenance opt-in, and say what its budget leaves out.
- Report bytes and time for the whole job, including conversion. Keep a
  case where the change does poorly.

[Contributing](../../CONTRIBUTING.md) lists the test commands. The
[evidence guide](../../docs/evidence.md) covers measured results and
their limits.
