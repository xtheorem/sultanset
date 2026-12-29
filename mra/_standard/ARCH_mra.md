---
title: MRA Document System - Workflow and Graph
type: architecture
system: mra
status: active
date: 2026-06-06
amended: 2026-12-22
description: Explains how MRA's four kinds and nine document types relate as a promotion workflow and as a typed frontmatter graph.
related:
  - SPEC_mra
  - PLAYBOOK_mra-adoption
---

# MRA Document System - Workflow and Graph

This guide shows how MRA's four kinds and nine document types interact.
See the [quick entry](README.md) for an overview. If this guide conflicts
with the [specification](SPEC_mra.md), the spec wins and this guide must
be amended (12.2).

## 1. Two views of the same system

- **Workflow.** Explicit acceptance and promotion turn findings and
  proposals into Rules and Guides. Observation, conflict resolution and
  Lessons feed the next inquiry.
- **Graph.** Documents are nodes. Typed frontmatter links preserve how
  knowledge earned authority. Use document IDs for these links.

For example, a decision names an experiment in `derived_from`. The
experiment records the result, limits and run locator. It remains evidence
after completion. A chart can help readers inspect the result, but they
can understand it without the chart ([spec](SPEC_mra.md) 9, 11.1.2, 13).

## 2. The workflow (promotion lifecycle)

```mermaid
flowchart TD
  subgraph Guesses [Guesses - inform, never bind]
    RES["research (RESEARCH_)"]
    PROP["proposals (PROPOSAL_)"]
    EXP["experiments (EXPERIMENT_YYYY-MM-DD_)"]
  end
  subgraph Rules [Rules - bind when active or accepted]
    DEC["decisions (DECISION_NNNN-)"]
    SPEC["specs (SPEC_)"]
  end
  subgraph Guides [Guides - guide when active or living]
    ARCH["architecture (ARCH_)"]
    PLAN["plans (PLAN_)"]
    PLAY["playbooks (PLAYBOOK_)"]
    REF["reference (REF_)"]
  end
  subgraph Lessons [Lessons - warn against regression]
    ARCHIVE["_archive (tombstones) and superseded decisions"]
  end

  RES --> DEC
  RES --> SPEC
  PROP --> DEC
  PROP --> SPEC
  PROP --> ARCH
  PROP --> PLAY
  EXP --> DEC
  EXP --> SPEC
  DEC --> SPEC
  DEC --> ARCH
  SPEC --> PLAY
  SPEC --> PLAN
  SPEC --> REF
  ARCH --> PLAY
  PLAN --> PLAY
  PLAN --> WORK["code, tests, repo practice"]
  PLAY --> WORK
  WORK -->|observation and feedback| EXP
  WORK -->|findings from real use| RES
  PROP --> ARCHIVE
  RES --> ARCHIVE
  SPEC --> ARCHIVE
  ARCHIVE -.->|consult, do not repeat| PROP
```

Guesses never bind on their own. Explicitly accept and promote their
content through a decision or, for straightforward choices, directly
into a spec, architecture, playbook or reference. The destination sets
the obligation ([spec](SPEC_mra.md) 9-12).

## 3. Document roles

Each baseline type has one prefix and conventional folder
([spec](SPEC_mra.md) 11.1). Read the following roles with status in mind.

| Type | Contribution |
|---|---|
| `SPEC_` | Defines required behavior. |
| `DECISION_NNNN-` | Preserves a consequential choice and rationale. Accepted decisions are immutable and superseded in place. |
| `ARCH_` | Maps stable structure and boundaries. |
| `PLAN_` | Sequences time-bounded work. |
| `PLAYBOOK_` | Describes a repeatable procedure. |
| `REF_` | Provides stable lookup material, including glossaries. |
| `PROPOSAL_` | Argues for change pending promotion or retirement. |
| `RESEARCH_` | Reports findings from study, review or use. |
| `EXPERIMENT_YYYY-MM-DD_` | Tests a hypothesis and records measurements. |

A `draft` spec informs, an `active` spec binds and a `superseded` spec warns.
Only an active project `<mra-root>/README.md` assigns kinds by heading
(`Rules`, `Guides`, `Guesses`, `Lessons`). See section 12.1.

## 4. The graph (typed edges)

| Edge | Meaning | Direction |
|---|---|---|
| `related` | Contextual connection | bidirectional in practice |
| `supersedes` / `superseded_by` | Replacement lineage | old <-> new |
| `superseded_by_on_accept` | Conditional supersession, effective once the target is accepted | precursor -> spec |
| `adopted_by` | Guess whose content was promoted, kept as provenance | source -> authority |
| `derived_from` | Provenance from research, review, or evidence | artifact -> source |
| decision <-> spec links | A decision constrains or explains a spec | decision <-> spec |
| spec <-> playbook links | A rule becomes a procedure | rule -> procedure |
| archive successor links | A retired artifact points to current authority | tombstone -> successor |

Follow these links to find the governing rule, its rationale and evidence,
its successor and any earlier attempts that failed.

Use document identities within the local graph. Trace work across
projects in prose, identifying the source, revision and relevant record
(spec 11.1.2, 13.2). Lineage may grow indefinitely. Required historical
context should not.

## 5. Authority and direction

Promotion can take a Guess into a Rule, then into guidance and practice.
Trace the links back to identify the source and its authority. Each
verb tells you how to act ([spec](SPEC_mra.md) 12.1).

- **Rules bind.** You MUST comply with accepted decisions, active specs
  and accepted inline rules. Record and settle conflicts under the
  project's rules (12.6).
- **Guides guide.** You SHOULD follow active architecture, plans, playbooks
  and active or living references. Explain deviations.
- **Guesses inform.** Use proposals, research and experiments as evidence.
  Never cite them as authority.
- **Lessons warn.** Consult superseded decisions and archive tombstones
  before reviving retired work, including rejected, abandoned, adopted
  or superseded proposals.

## 6. Standalone shape

Markdown, frontmatter and typed links work offline for any actor without
a runtime or agent ([spec](SPEC_mra.md) 2.1). Optional integrations sit
outside the graph.

| Surface | Role |
|---|---|
| `mra-schema.yml` | Declares local fields, types and systems without adding nodes. |
| `INDEX.md` | Lists nodes mechanically for discovery. Carries no authority (11.9). |
| Validation tools | Report findings without changing conformance. |
| `AGENTS.md` | Adapts governance for agents. |
| Downstream systems | May declare extensions and project the graph. MRA remains independent. |
| External exports | Generate status-filtered views. Canon stays in MRA form. |

Adopters vendor an immutable, versioned, flat five-file Markdown bundle at
`<mra-root>/_standard/` for offline use (22). A flat project export for
outside readers is a lossy, read-only snapshot. It cannot replace the
release bundle.

## 7. Why this matters

Readers can trace a claim from observation to acceptance and see exactly
where it became binding. A link alone cannot turn a guess into a rule.
