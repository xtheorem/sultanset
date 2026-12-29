---
title: Mimros Repo Architecture (MRA) - Quick Entry
type: reference
system: mra
status: active
date: 2026-11-27
amended: 2026-12-22
description: Summarizes MRA's four kinds, nine principles, four defaults, and standard files; SPEC_mra.md wins any disagreement.
related:
  - SPEC_mra
  - ARCH_mra
  - PLAYBOOK_mra-adoption
---

# Mimros Repo Architecture (MRA)

This summary **guides**. [SPEC_mra.md](SPEC_mra.md) governs and wins
any conflict (12.1). Adopters keep this folder read-only at
`<mra-root>/_standard/` (22.3).

## Four kinds (`SPEC_mra` 4, 12.1)

Read `type` and `status` together. Filenames and folders alone cannot
establish authority. Only the active project `<mra-root>/README.md` assigns
kinds by section (12.1).

| Kind | Verb | Obligation | Typical families (`SPEC_mra` 11.1) |
|---|---|---|---|
| **Rule** | **binds** | MUST comply. Record and settle conflicts. | `SPEC_`, `DECISION_NNNN-` |
| **Guide** | **guides** | SHOULD follow. Explain deviations. | `ARCH_`, `PLAN_`, `PLAYBOOK_`, `REF_` |
| **Guess** | **informs** | Evidence and argument only. Never authority. | `PROPOSAL_`, `RESEARCH_`, `EXPERIMENT_YYYY-MM-DD_` |
| **Lesson** | **warns** | Consult before reviving. | `_archive/` and superseded decisions |

Pre-active states (`draft`, `proposed`, `planned`) inform. Retired states
warn (12.1).

## Nine design principles (`SPEC_mra` 2)

- **Form.** *Clarity* gives every actor the same reading. *Simplicity*
  starts small and grows by elaboration.
  *Independence* through plain Markdown without required tools, agents or loops.
- **Coherence.** *Identity* aligns names, folders, metadata and status.
  *Meaning* preserves claims, reasons, conditions and sources.
  *System* maps boundaries and dependencies through architecture.
- **Method.** *Evidence* informs. Explicit acceptance commits. *Flow* keeps
  work moving and conflicts visible with settlement points. *Memory*
  preserves lessons and retires the rest.

## Four named defaults (`SPEC_mra` 12.6)

The spec fixes all rules except named defaults. These apply when project
rules are silent. Only one override per default can apply. It requires an
accepted rule quoting the exact name (12.6).

- **Who accepts a rule** - Whoever holds governance authority for the repository.
- **What counts as acceptance** - Explicit assent to identifiable text by
  that authority. Record `accepted` or `active` status or a marked accepted
  list item under `## Rules` on `<mra-root>/README.md`.
- **When to settle a conflict** - Resolve rule conflicts before approving
  affected work for use or completion. If discovered later, name and meet
  a remediation point. Resolve others by a named release or, without
  releases, a named milestone.
- **Where to record a conflict** - In or linked from the affected work's
  record. Until one exists, use a Guess and link it once the record exists.

## Starting and growing (`SPEC_mra` 6, 15)

Start with `<mra-root>/_standard/` alone (6.1). When needed, copy the
optional project README from the [playbook](PLAYBOOK_mra-adoption.md)
(15). Prefer type folders from the first file. Placement directly in
`<mra-root>/` is valid (6.3, 11.1.1).

Keep reasoning in the record and new media with its owner outside MRA.
Check links in a clean checkout (6.3, 13). Completed experiments can
remain evidence (9, 12.1).

Taking over work from another project? Use the four questions in the
[adoption playbook](PLAYBOOK_mra-adoption.md) to plan the handoff.

## Files in the standard (`SPEC_mra` 22.3)

- `README.md` - this summary.
- [SPEC_mra.md](SPEC_mra.md) - binding standard and defaults.
- [ARCH_mra.md](ARCH_mra.md) - workflow, promotion and relationships.
- [PLAYBOOK_mra-adoption.md](PLAYBOOK_mra-adoption.md) - procedures and templates.
- `REF_mra-release.md` - generated notice with version, checksums,
  adopter action and licence.
