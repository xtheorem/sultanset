---
title: MRA Adoption and Operating Playbook
type: playbook
system: mra
status: active
date: 2026-06-07
amended: 2026-12-22
description: Guides a repository through adopting MRA - vendoring the flat _standard/ bundle, day-one start, optional project page, operating guidance, migration controls, and starter templates.
related:
  - SPEC_mra
  - ARCH_mra
tags:
  - mra
  - adoption
  - documentation
---

# MRA Adoption and Operating Playbook

Use this playbook to install MRA, add records, migrate existing documents
and manage them day to day. Humans and agents can follow it without
additional systems. Start with the [summary](README.md).
The [specification](SPEC_mra.md) wins any disagreement.

## Day-one start: vendor the standard

The governing version must be readable offline from a normal checkout
([spec](SPEC_mra.md) 22.2). Use `mra/`, substituting `docs/mra/` throughout
only when a top-level folder is impractical. Keep `docs/` for user documentation.

The ZIP includes the `_standard/` prefix. Extracting into the MRA root
preserves any project README and creates this read-only folder.

```text
mra/
`-- _standard/
    +-- README.md                  # quick entry summary (guides, never governs)
    +-- SPEC_mra.md                # the binding standard and named defaults
    +-- ARCH_mra.md                # how the document types relate
    +-- PLAYBOOK_mra-adoption.md   # this file
    `-- REF_mra-release.md         # release, checksums, adopter action, licence
```

1. Check the entire MRA root, including `_archive/`, for conflicting names.
   The bundle reserves `SPEC_mra`, `ARCH_mra`, `PLAYBOOK_mra-adoption`
   and `REF_mra-release`.
2. Limit forced LF conversion in `.gitattributes` to known text paths.
   Use `mra/**/*.md text eol=lf` and `mra/mra-schema.yml text eol=lf`.
   Check inherited attributes and protect frozen files with specific
   `-text` entries.
3. Extract the release ZIP into `mra/`. Commit all five files unchanged.

**Installation is complete.** The four defaults apply wherever project
rules are silent (12.6). No project README, `SPEC_project-core.md` or
`AGENTS.md` is required. We recommend linking the root README to
`mra/README.md` if present, otherwise to `mra/_standard/README.md`.

Keep only one installation per MRA root. Its `REF_mra-release.md`
identifies the governing release. Never edit `_standard/` or add project
documents or versioned folders there. Edits create a fork. Extend MRA through project
documents and `mra-schema.yml`. Closed `system` vocabularies exclude the
bundle. Include `mra` only if project documents use `system: mra`.

## Upgrading `_standard/`

1. Read **"What an adopter must do"** in the new `REF_mra-release.md`
   or changelog.
2. Compare committed bundle files with checksums in the installed
   `mra/_standard/REF_mra-release.md`. Resolve mismatches first to
   preserve local edits.
3. Replace all of `mra/_standard/` with the new release in one dedicated
   commit. Its diff shows exactly what changed. Read prior text offline
   with `git show <commit>^:<path>`.
4. Update project documents as needed in later commits. For side-by-side
   migration, use a branch with a separate checkout or untracked temporary copy.
   Never commit two active standards to the default branch.
5. Never move old versions to `_archive/`. Git retains them, and archived
   copies duplicate live identities.

## When you have something to record

For a curated map with short Rules, Guides, Guesses and Lessons, copy
the optional `mra/README.md` template below.

For standalone documents, choose by current purpose using the
[migration table](#migration-classification). Create each type's folder
with its first file, for example `mra/specs/SPEC_project-core.md` or
`mra/decisions/DECISION_0001-who-accepts.md`. Direct placement under
`mra/` is also valid without warning ([spec](SPEC_mra.md) 11.1.1).
On retirement, follow section 10. Keep decisions in place and archive
other records with their prefixes and tombstones.

## Illustrations, publications and evidence

Keep the meaning in the record, including what a diagram demonstrates.
Prefer inline text diagrams. For standalone files use the directories
already maintained by their owners. One optional layout, created on demand:

| Material | Example home |
|---|---|
| Explanation, guide or user reference | `docs/explanation/`, `docs/guides/` or `docs/reference/` |
| Images shared across documentation | `docs/images/` |
| Manuscript, bibliography and figure sources | `docs/papers/<slug>/` with `figures/` |
| Briefing, training or review deck | `docs/presentations/<slug>/` with `images/` |

Keep one editable source. Select site inputs explicitly and inspect the
output for drafts, notes, unpublished sources and `docs/mra/`. Site exclusions
cannot protect private material in a public repository.

When upgrading from 0.4.0, inventory `mra/assets/` and archived exhibits.
Move illustrations with their consumers when safe. Check links in a clean
checkout and verify digests before and after moving evidence. Leave the
lesson, observation and limitations in Markdown. Cite a local result in
prose, for example "Run 17 measured 23 ms at p95. The output is
`data/run-17/result.json`." Keep relationship fields for MRA identities.
Review existing decisions under section 11.2.2 before touching references.

## Operating guidance

These practices require no additional types, fields or tools.

- **Conflicts.** Record the disputed passage, challenge, affected choice
  and settlement point. Keep reasons for declining corrections beside the claim.
- **Citations.** Check the source body supports the claim. Flag mismatches
  with its declared kind without reclassifying it by inspection.
- **Retirement.** Name the observation that would justify reopening an idea.
- **Promotion.** Record each claim's destination, adopted wording, deferrals
  and changed links. Archive the source once adopted claims have a home.
- **Age.** Identify changes in source, synthesis, context or priority.
- **Structure.** Before adding a type, field, declared folder or index,
  name a question readers struggle to answer.
- **Proposals.** Identify passages or documents to amend, supersede or
  retire. Describe any additions.
- **Review.** Agreement alone supplies no evidence. Close failed checks only
  with evidence of a pass or a governing rule showing they do not apply.
- **Experiments.** For tests underpinning rules, record success criteria
  in `EXPERIMENT_YYYY-MM-DD_` before running the test.
- **Flat exports.** For a single-folder copy of active records for outside
  readers, see `REF_mra-flat-bundle` in the MRA source repository. The
  standard bundle omits this optional guide.

### Worked conflict

A test expects seven days of retention. An accepted decision sets thirty.
Record the test, disputed clause and consequences in the affected work.
Under the defaults, settle this rule conflict before approving the change.
If the rule still stands, repair the test and check the implementation.
If the owner accepts a shorter period, record a new decision naming exactly
which clause it replaces, preserve the remaining clauses and the original
decision, and name when the spec will absorb the change. Recheck behavior.
An experiment showing lower costs informs either choice.

## Taking over work from another project

**Project succession** transfers responsibility for work. A change of
host or an upgrade alone leaves the same project in charge. For a split
or merger, answer these questions for each responsibility.

### What continues?

Name the contract, current owner, consumers and source revision. Review
the relevant rules, evidence and failures. **Distillation** keeps the
claim, its reasons, limits and a useful check. For a costly mistake,
record what failed, why and when to reconsider. Keep open questions
visible.

### What changes?

Record which assumptions still hold. If sources disagree, state the
conflict, who will resolve it and by when (spec 12, 12.6). **Lineage**
traces each adopted position to its source. Cite it safely in prose
(spec 13.2, 14). Two projects can both have a decision 0001.

Start a new project with its own decision sequence. Leave earlier
decisions in their original context. Prepare imported specs as drafts
until explicitly accepted. Apply the same care to copied project pages,
where a single list item may express a rule. A founding decision can
accept several identified positions together. A small project can
record an accepted rule on its project page (spec 12.1). Keep original
records intact when continuing the same project.

### What moves?

Agree where new work goes, which fixes remain in the predecessor and
when to revisit that cutoff. Name the event that changes ownership,
who accepts changes before and after it, and what happens if a check
fails. Local adoption can precede the handoff. Where a predecessor
cannot participate, state what the successor undertakes and leave the
predecessor's disposition unconfirmed.

With the predecessor unavailable, explain the contract and check a
representative use with declared dependencies. Reconcile changes since
the baseline. When the agreed conditions hold, record the effective
handoff on both sides where possible. Supersede only the affected
clauses through a new decision and identify what still applies
(spec 11.2.2). A plan can track several transfers. It cannot accept rules.

### What remains?

Account for data, support, users and pending work. Transfer or explicitly
conclude each responsibility before closing a project. Before finalizing
the last revision, leave a notice in the repository README and any
project page naming successors, discontinued work and the end of
active maintenance. Preserve historical statuses.

A deep archive preserves the predecessor separately from the receiving
MRA. Identify the final revision and retained evidence, including any
material outside Git. Verify that an authorized reader can recover a
cited item and check its identity.

Follow section 10.3 for local archive searches. Leave local history
under section 10 and create no tombstones for records never held here.
Consult a live or retired predecessor to answer a specific question,
such as a disputed claim, a missing rationale or a rejected approach
worth reopening. Record the missing explanation locally.

## Migrating an existing repository

For existing records scattered across the project:

1. Commit the unchanged release under `mra/_standard/`.
2. Inventory all Markdown and governance material before moving anything.
3. Map old paths to new ones by current purpose. Review the map first.
4. Search code, configuration, READMEs, CI, docs, tests, root metadata,
   `.github/` and tool or agent rules for paths, filenames, titles,
   spec and decision IDs, and anchors.
5. Move clear cases in small batches. Leave others until classified.
6. Repair links, prose, configuration paths, fixtures, indexes and
   comments. Preserve references only for clear historical provenance
   and record why.
7. Check for broken links and stale paths. Update `mra/README.md` if
   present. Record unresolved items in Follow-Up.

### Optional agent kickoff prompt

After vendoring `mra/_standard/`, adapt this optional prompt and its
review pauses as needed.

```text
Adopt MRA in this repository by following
mra/_standard/PLAYBOOK_mra-adoption.md (vendored with the MRA standard).

Scope: folder discipline, naming scheme, metadata, four kinds, named defaults,
and archive doctrine only.
Do NOT add any system beyond MRA. Do NOT edit anything under mra/_standard/.

Work in this order and pause for my review between phases:
1. Confirm mra/_standard/ is intact. Create mra/README.md,
   mra/specs/SPEC_project-core.md, or root AGENTS.md only where requested.
2. Build the Document Inventory ledger from the existing docs you find.
3. Propose the Migration Map (old path -> new MRA path, type, rationale). Stop
   for approval before moving anything.
4. After approval, build the Reference Map by searching code/config/CI/docs/
   tests for references to the moved docs.
5. Move approved docs in small batches, then repair references per the
   Reference Map.
6. Verify: no broken links, no stale path strings, open items recorded in
   Follow-Up.

Keep everything Markdown/GFM. Do not delete anything; archive superseded docs
with tombstones. Ask before any ambiguous classification.
```

### Migration classification

| Current purpose | New home |
|---|---|
| Required behavior the system must satisfy | `mra/specs/SPEC_*.md` |
| Consequential decision and rationale | `mra/decisions/DECISION_NNNN-*.md` |
| Stable system shape | `mra/architecture/ARCH_*.md` |
| Time-bounded roadmap or migration plan | `mra/plans/PLAN_*.md` |
| Repeatable procedure (dev, ops, or workflow) | `mra/playbooks/PLAYBOOK_*.md` |
| Stable lookup reference or glossary | `mra/reference/REF_*.md` (`REF_glossary.md`) |
| Not-yet-accepted change argument | `mra/proposals/PROPOSAL_*.md` or `PROPOSAL_*/` |
| Findings from study, review, or real use | `mra/research/RESEARCH_*.md` |
| Hypothesis-driven test or comparison | `mra/experiments/EXPERIMENT_YYYY-MM-DD_*.md` |
| User-facing product docs | keep under root `docs/` |
| Superseded decision | keep in `mra/decisions/` |
| Other superseded, rejected, adopted, abandoned or obsolete material | `mra/_archive/<origin-folder>/` (or `mra/_archive/` for root files) with tombstone |

False positives:

- A session checklist is not automatically a durable `PLAN_`.
- A stray idea is not a `PROPOSAL_` unless it argues for a concrete change.
- An old `docs/design.md` might be user docs, architecture, a proposal, or
  obsolete. Classify by current use.

### Migration ledgers

Copy the Document Inventory, Migration Map, Reference Map and Follow-Up
tables from the adoption plan under [Starter templates](#starter-templates).
Keep them in `mra/plans/PLAN_mra-adoption.md` or, for formal review,
`mra/proposals/PROPOSAL_mra-adoption/checklist.md`.

### No-script default

For fewer than roughly 50 durable documents, manual search and Markdown
ledgers are usually safer and easier to review. Scripts can help with
hundreds of repeated renames or broken links. Keep classification, naming,
archiving and acceptance under human or designated-role review.

## Starter templates

Quote free text in YAML, particularly a colon followed by a space, as in
`description: "Trial: measures queue latency under load."` Validate a sample
from each generator after a port. Use a scalar `system` and check lifecycle
states against the evidence. A finished experiment may stay `complete`.

Copy only the templates you need into the target repository and replace
placeholders such as `<PROJECT_NAME>`, `<SYSTEM_SLUG>`, and `<DATE>`.

The template blocks in this section may be copied and modified without
attribution. The rest of this document is licensed as stated in
`REF_mra-release.md`.

### Optional `mra/README.md` (project page)

````markdown
---
title: "<PROJECT_NAME> Project Memory"
type: reference
system: <SYSTEM_SLUG>
status: active
date: <DATE>
description: "Curated map and project-level statements for <PROJECT_NAME>, organized by MRA's four kinds."
---

# <PROJECT_NAME> Project Memory

This repository uses Mimros Repo Architecture (MRA). The governing standard is
vendored at [`_standard/SPEC_mra.md`](_standard/SPEC_mra.md) (quick summary:
[`_standard/README.md`](_standard/README.md));
[`_standard/REF_mra-release.md`](_standard/REF_mra-release.md) states the
release. Do not edit anything under `_standard/`.

Each headed section below carries its own MRA kind (`SPEC_mra` 12.1). Links
route readers to documents whose own `type:` and `status:` govern; under
`## Rules`, only a list item stating its acceptance (for example
`- Accepted 2026-12-01: ...`) acts as an inline rule. When an inline entry
grows into its own file, leave a link here rather than a second copy.

## Rules

What must be so (**binds**). Quote the exact default name from `SPEC_mra` 12.6
to override a standard default. Example of an accepted inline rule:
`- Accepted 2026-12-01: When to settle a conflict - settle prototype discrepancies before the prototype is accepted.`

## Guides

What is so, and how we work (**guides**).

## Guesses

What might be so (**informs**). Never treat an entry here as a rule.

## Lessons

What was tried and retired (**warns**). Read before proposing a major change.
````

### Optional `mra/specs/SPEC_project-core.md`

````markdown
---
title: "<PROJECT_NAME> Project Core"
type: spec
system: <SYSTEM_SLUG>
status: active
date: <DATE>
description: "Defines <PROJECT_NAME>'s local governance boundaries, non-negotiables, and conventions under MRA."
related: []
---

# <PROJECT_NAME> Project Core

## Purpose

This spec defines the local governance contract for `<PROJECT_NAME>` under the
vendored MRA standard (`mra/_standard/SPEC_mra.md`).

## Scope

- Durable internal governance lives under `mra/`.
- User-facing documentation (if any) remains under root `docs/`.
- Nothing under `mra/_standard/` is edited locally.

## Non-negotiables

- *(State project-specific invariants here.)*
````

### Optional root `AGENTS.md`

````markdown
# AGENTS.md

This repository uses Mimros Repo Architecture (MRA) for durable internal
project knowledge. The governing standard is vendored at
`mra/_standard/SPEC_mra.md` (quick summary: `mra/_standard/README.md`), and
`mra/_standard/REF_mra-release.md` states the release. Do not edit anything
under `mra/_standard/`.

## Reading Order

Before making non-trivial changes:

1. `mra/README.md` when present, otherwise `mra/_standard/README.md`.
2. Any project constitution or `mra/specs/SPEC_project-core.md` if present.
3. Relevant active `SPEC_*.md` documents.
4. Referenced accepted `DECISION_NNNN-*.md` documents in `mra/decisions/`.
5. Relevant `PLAYBOOK_*.md` and `PLAN_*.md` documents.
6. Relevant `ARCH_*.md` documents for context.
7. `mra/_archive/` before proposing major new architecture, specs, or refactors.

## Authority and Four Kinds

Reality order (what is): source code and tests, then active specs, then
accepted decisions.

Normative order (what should be): accepted decisions, then active specs (and
accepted inline rules on `mra/README.md`), then tests, then code.

- **Rules** (`SPEC_`, `DECISION_NNNN-`, marked accepted items under `## Rules`
  on `mra/README.md`) **bind**. Record conflicts with a named settlement point
  and settle them per `SPEC_mra` sections 12 and 12.6.
- **Guides** (`ARCH_`, `PLAN_`, `PLAYBOOK_`, `REF_`) **guide**.
- **Guesses** (`PROPOSAL_`, `RESEARCH_`, `EXPERIMENT_YYYY-MM-DD_`) **inform**
  and never bind without explicit acceptance.
- **Lessons** (`_archive/`, superseded decisions) **warn**.

## Working Rules

- Never treat guesses as binding; acceptance is explicit.
- Do not commit execution scratchpads by default.
- Use GitHub Flavored Markdown and relative links (no wikilinks or embeds).
- Do not edit accepted or superseded decisions except under a repository-wide
  port decision authorized by `SPEC_mra` section 11.2.2.
- Nothing in `mra/` is secret; credentials or sensitive data there are defects.
````

### Optional `mra/mra-schema.yml`

A repository with no declaration validates against the MRA baseline alone. Add
this file only when the repository needs its own fields, types, statuses, or a
closed `system` vocabulary ([`SPEC_mra.md`](SPEC_mra.md) section 11.6).

````yaml
# <PROJECT_NAME> MRA schema declaration. Delete what you do not need.
mra_schema: 1

# Close the vocabulary only if an undeclared slug should be an error.
# Files inside `mra/_standard/` are excluded from this check; include `mra`
# here only if your own documents use `system: mra`.
systems:
  open: false
  values:
    - <SYSTEM_SLUG>  # one slug per subsystem this repository owns

# Extension fields. Each needs an owner and a stated meaning.
fields:
  owner_team:
    shape: text
    owner: project
    description: Example extension field - the team accountable for the document.
````

### Optional `mra/plans/PLAN_mra-adoption.md`

````markdown
---
title: "MRA adoption migration"
type: plan
system: <SYSTEM_SLUG>
status: active
date: <DATE>
description: "Tracks the inventory, migration map, reference repairs, and unresolved work for adopting MRA in this repository."
related: []
---

# MRA adoption migration

## Document Inventory

| Original path | Original title/name | Current purpose | Keep? | Notes |
| --- | --- | --- | --- | --- |

## Migration Map

| Original path | New path | MRA type | Status | Action | Rationale |
| --- | --- | --- | --- | --- | --- |

## Reference Map

| Referencing file | Old reference | New reference | Kind | Fixed? | Notes |
| --- | --- | --- | --- | --- | --- |

## Follow-Up

| Item | Owner | Status | Notes |
| --- | --- | --- | --- |
````

## Adoption checklist

- [ ] One flat, unchanged five-file bundle under `mra/_standard/` includes
      `REF_mra-release.md`. No duplicate or in-place copy remains.
- [ ] Root README links to `mra/README.md` or `mra/_standard/README.md`.
- [ ] For migrations, all four ledgers and reference repairs are complete.
- [ ] Retired records have tombstones. Decisions stay in place.
- [ ] Active durable records have `title`, `type`, `system`, `status` and
      useful one-sentence descriptions where required (11.7).
- [ ] Filenames match their types. No empty folders were pre-created.
- [ ] Local extensions are declared (11.6) and preserve universal rules.
- [ ] MRA documents use GFM, LF and relative links with forward slashes.
- [ ] MRA contains no credentials or secrets.
