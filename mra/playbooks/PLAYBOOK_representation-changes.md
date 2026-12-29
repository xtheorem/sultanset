---
title: Reviewing representation changes
type: playbook
system: sultanset
status: active
date: 2026-12-29
description: Checks correctness, opt-in maintenance and end-to-end costs of a proposed layout or algorithm.
---

# Reviewing representation changes

Use this guide for a new layout, selector heuristic or optimized kernel.
Start with one caller task and a case where the existing path loses.
Use the [architecture guide](../architecture/ARCH_exact-sets.md) to identify
all callers that share the path.

## 1. Specify the answer independently

Write down width, domain length, membership rule and operation. For small
widths enumerate the domain against a plain set. Include empty, full,
duplicate, clipped and non-byte-aligned cases. Check both the result and
refusals. At 1,024 bits use independently constructed keys or identities
with a known count. Include the top bit and the largest legal key.

For a selector change, compare membership, ordered output, cardinality,
rank and select with a packed control. Verify any exceptions on both
sides of a boundary. For a kernel, compare the portable and accelerated
paths including the tail. Check the affected Rust and Python surfaces
using the [contributor commands](../../CONTRIBUTING.md).

## 2. Identify when work happens

An edit that crosses a density threshold is a useful regression case.
The default mutable set should still wait for a request to retune.
The [Python maintenance tests](../../bindings/python/tests/test_m21_evolution.py)
fill two regions and check the difference between 8,191 and 8,192 bytes
of conversion budget. Check a second edit that would reverse the choice.
Separate compaction from conversion. Document ordinary growth and any
temporary copies even when the final representation is smaller.

## 3. Measure the complete task

Compare the same answers with the same inputs. Record the revision,
toolchain, flags, machine class, thread count, seeds and baseline.
For a stochastic trial start with fresh entropy and save the effective
seed. Report preparation, per-query work and cleanup separately. If a
new index costs an extra B seconds to build and saves S seconds per
query, the first strict win at constant positive S is query
`floor(B / S) + 1`. There is no break-even under that model if S is
nonpositive and B is positive. Verify the estimate with a real trace.

Price logical buffers, peak memory and serialized bytes separately.
For transfer, state whether encoding, transport and decoding are timed.
Report energy only when measured with a stated boundary. Include a
negative control and preserve results that contradict the proposal.

## 4. Make review possible from a clean checkout

Bring the smallest useful input or generator, expected answer and replay
commands into the same change. Pin external data by digest. Keep private
inputs and absolute paths out of fixtures. If the original data cannot
travel, narrow the claim to what the public case demonstrates.

Check the [qualification procedures](../../experiments/qualification/README.md)
that apply. Record the limitations alongside the result. A correct
optimization can still be a poor default when setup, memory, portability
or worst-case behavior dominate.
