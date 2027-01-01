---
title: SultanSet engineering record
type: reference
system: sultanset
status: active
date: 2026-12-29
description: Maps the product contracts, tests and reproducible evidence used by maintainers.
---

# SultanSet engineering record

Start with the [library overview](../README.md) for examples or the
[contributor guide](../CONTRIBUTING.md) for build commands. This tree
uses [Mimros Repo Architecture](_standard/README.md). See the
[installed release](_standard/REF_mra-release.md) for the version and checksums. The [standard](_standard/SPEC_mra.md)
defines how to interpret records here.

## Rules

The project owner required caller control of maintenance on 2026-12-28.
Automatic selection is allowed at construction. Once a set is live,
reads and edits must not independently retune the layout, compact it,
prepare an optional index or schedule background maintenance. A caller
can request maintenance explicitly or enable an optional policy.
Ordinary updates can still allocate, shift keys and remove empty regions.
See the [maintenance guide](../docs/guides/evolution.md) and
[regression tests](../bindings/python/tests/test_m21_evolution.py).

## Guides

- [Release checklist](playbooks/PLAYBOOK_release.md) follows a candidate
  from a clean checkout to independent registry installs.
- [Architecture](architecture/ARCH_exact-sets.md) explains where the
  logical set ends and representation choices begin.
- [Changing a representation](playbooks/PLAYBOOK_representation-changes.md)
  follows a proposed optimization from an independent oracle to a reviewable change.
- [Version and format limits](../RELEASE.md) and [upgrade notes](../CHANGELOG.md)
  describe the 0.2.0 candidate. A successful local build does not establish
  registry availability.

## Evidence

- [Matched inventories](experiments/EXPERIMENT_2026-12-29_matched-inventories.md)
  shows why even all pairwise counts can miss a useful difference.
- [Evaluation guide](../docs/evidence.md) separates retained buffers,
  file lengths and elapsed time. It includes workloads where another
  implementation wins.

## Where work belongs

Use this repository for library changes, tests, user documentation,
issue reports and release inputs. A contributor should be able to
reproduce a regression from these files and declared dependencies.
For work developed elsewhere, bring the relevant reasoning, limitations,
control and test into the change. Use a synthetic case when original data
cannot be shared. Leave unsupported performance claims out of release copy.

This is a new repository history for the existing SultanSet project.
The architecture guide summarizes earlier design choices. It does not
copy earlier decision numbers or imply approval of new proposals.
Record future decisions here when accepted. See the [adoption guide](_standard/PLAYBOOK_mra-adoption.md#taking-over-work-from-another-project)
for how to carry forward evidence and distinguish its source from its authority.
