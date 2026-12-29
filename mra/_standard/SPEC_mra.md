---
title: Mimros Repo Architecture (MRA)
type: spec
system: mra
status: active
date: 2026-06-05
amended: 2026-12-22
version: 0.6.0
description: Defines the binding repository-governance contract for durable project knowledge - design principles, four kinds, nine-type taxonomy, named defaults, archive doctrine, and standalone distribution.
related:
  - ARCH_mra
  - PLAYBOOK_mra-adoption
---

# Mimros Repo Architecture (MRA)

## 1. Purpose

Mimros Repo Architecture (MRA) governs durable internal project knowledge.
It tells contributors and tools where to find the project's meaning, rules
and decisions. This specification binds.

Development workflows, agents and spec generators can produce working
material. MRA leaves those processes to the project and defines what to
keep, where it belongs, what authority it carries and how to retire it.

## 2. Design principles

MRA is inspired by the scientific method: guess boldly, test against reality,
record what was found, and stay open to being wrong. It applies that practice
to building things, and it is not tied to the technology of the moment.

Building also needs judgement, and some of it, such as design taste, is
subjective. MRA keeps two things apart: the evidence a choice rests on, and the
judgement of whoever accepts it. A choice with both is strongest.

*Form: one small framework, independent of tools, for humans, non-humans and
any combination of them.*

1. **Clarity. One reading for every actor.** Every file, or headed section of
   the one-page start, carries one of four kinds, and the kind tells any reader
   what to do with it. Humans, non-humans and any combination of them owe it
   the same response.
2. **Simplicity. Start tiny; grow by elaboration.** One page is enough to
   begin, and structure is added only when its benefit is clear.
3. **Independence. Independent of tools and actors.** It is plain Markdown,
   needs no particular AI model, agent, platform or working loop, and works
   alone or beneath another framework.

*Coherence: every file stands on its own and shows its place in the whole.*

4. **Identity. Files say what they are.** A file's prefix, folder and
   frontmatter agree wherever they are used, and its status says whether it
   still applies.
5. **Meaning. Carry the meaning; cite the source.** A document carries its
   claim, its reason, and the conditions it holds under, so it still stands
   when a source is gone.
6. **System. See each part in the whole.** Boundaries and dependencies are
   explicit, so a change is judged by its effect on the whole. Architecture is
   the shared map of how the parts fit.

*Method: learn from evidence, settle conflicts in time for the decisions they
affect, and retain only what still serves.*

7. **Evidence. Evidence informs; acceptance commits.** Testing, real use and
   independent review are preferred to speculation, and a guess is never passed
   off as a finding. Evidence can support or overturn a claim and reopen any
   rule; a rule takes effect only when the role the project designates
   explicitly accepts it.
8. **Flow. Keep the work moving; keep conflicts in view.** When code, rules,
   documents or evidence disagree, the conflict is written down, never hidden
   or quietly chosen, and a conflict carried forward names the point by which
   it is settled. The project's rules say which conflicts stop the work at once
   and which may ride, and may say so differently by phase.
9. **Memory. Keep what is useful; let the rest cool.** Lessons are kept and the
   rest is retired, so the tree reflects what the project is now, not how long
   it has lived.

MRA is held to these principles itself.

### 2.1 The Standalone Contract

Under **Independence** (principle 3), any Git repository can adopt MRA
as-is. A repository satisfying this standard MUST remain usable and
conforming without an external system or runtime. Readers MUST be able
to interpret it with just a text editor and the repository files.

MRA core MUST NOT require any of the following:

- External workflows, knowledge graphs or companion systems.
- A particular AI agent, agent platform or `AGENTS.md` file.
- Network access during normal repository use.
- Python or other executable tooling.
- A particular editor or note-taking workbench.
- Folders outside the MRA root.

Copying the MRA root carries the doctrine, taxonomy, authority rules and
any local metadata declaration. Validation is optional. A passing check
cannot establish conformance if the files violate this spec, and skipping
validation cannot invalidate conforming files.

Use optional profiles (19), declared extensions (11.6) and generated
projections for compatibility. External systems MAY depend on MRA.
MRA MUST NOT depend on them or require their fields in core.

## 3. Root and Scope

Throughout this specification, `<mra-root>` means `mra` (canonical) or
`docs/mra` (brownfield). Both use the same structure. Projects using
`docs/mra/` MUST translate all `mra/` references in local guidance and
any optional agent instructions accordingly.

Root `docs/` remains reserved for user documentation and site workflows
such as MkDocs, Docusaurus, Sphinx and GitHub Pages (16).

MRA reserves two folders under `<mra-root>/`.

- `_archive/` - tombstoned retired material (section 10).
- `_standard/` - the read-only vendored MRA release bundle (section 22.3).

## 4. Four Kinds

Each kind tells readers how to act on a document (12.1). Section 5 maps
each baseline type to its prefix and conventional folder.

### 4.1 Rules (**binds**)

Active specs state what the system MUST satisfy. Accepted numbered
decisions record consequential choices and their rationale. Both bind,
as do accepted inline rules on the project page (12.1).

### 4.2 Guides (**guides**)

Architecture explains system shape. Plans sequence work, milestones or
roadmaps. Playbooks describe repeatable procedures. References provide
stable lookup material, including glossaries. Follow guides unless you
state a reason to deviate.

### 4.3 Guesses (**informs**)

Proposals argue for change. Research records findings from study, review
and real use. Experiments test hypotheses and report measurements.
Guesses never bind on their own. Their content enters Rules or Guides
through explicit acceptance.

### 4.4 Lessons (**warns**)

Consult retired work before reviving a path. The archive holds tombstones
for superseded, adopted, rejected, abandoned or obsolete material (10).
Superseded decisions stay in `decisions/`. Projects may also record one-line
lessons under `## Lessons` on `<mra-root>/README.md`.

## 5. Decision Tree

Choose by current purpose. Each baseline type has one prefix and one
conventional folder.

| If you are... | Create... | Conventional folder | Kind |
|---|---|---|---|
| Defining required behavior the system must satisfy | `SPEC_` | `specs/` | Rule |
| Recording a consequential choice and its reasoning | `DECISION_NNNN-` | `decisions/` | Rule |
| Describing system shape at scale | `ARCH_` | `architecture/` | Guide |
| Sequencing work toward a bounded outcome | `PLAN_` | `plans/` | Guide |
| Describing any repeatable procedure (dev, ops, or workflow) | `PLAYBOOK_` | `playbooks/` | Guide |
| Maintaining stable lookup material or a glossary (`REF_glossary.md`) | `REF_` | `reference/` | Guide |
| Arguing for change not yet accepted | `PROPOSAL_*.md` or `PROPOSAL_*/` | `proposals/` | Guess |
| Recording findings from study, review, or real use | `RESEARCH_` | `research/` | Guess |
| Testing a hypothesis or comparing alternatives | `EXPERIMENT_YYYY-MM-DD_` | `experiments/` | Guess |
| Retiring an accepted decision | supersede in place | `decisions/` | Lesson |
| Retiring a superseded, adopted, rejected, abandoned or obsolete non-decision | tombstone + move | `_archive/<folder>/` (or `_archive/` for root files) | Lesson |

A session checklist need not become a durable plan. An idea qualifies as
a proposal only when it argues for a concrete change.

## 6. Maturity Model

Create folders as needed. Projects SHOULD NOT pre-create empty folders.

### 6.1 Minimum Core

Day one requires only the flat, read-only standard bundle at
`<mra-root>/_standard/`:

```text
project/
+-- README.md                         # recommended link to mra/README.md or mra/_standard/README.md
`-- mra/
    `-- _standard/                    # flat vendored MRA release bundle (section 22.3)
        +-- README.md                 # quick entry summary (guides, never governs)
        +-- SPEC_mra.md               # the binding standard and named defaults
        +-- ARCH_mra.md               # workflow and graph
        +-- PLAYBOOK_mra-adoption.md  # adoption steps, guidance, starter blocks
        `-- REF_mra-release.md        # release version, checksums, adopter action, licence
```

The bundle alone conforms. Write project documents only when needed.

For a single project page, copy the optional `<mra-root>/README.md`
starter from `PLAYBOOK_mra-adoption.md` (15). Add entries under
`## Rules`, `## Guides`, `## Guesses` and `## Lessons`.

Projects using AI agents MAY add a root `AGENTS.md` or another
platform-owned adapter (20). All adapters are optional.

### 6.2 Constitution Pattern

Promote principles governing all future work to
`<mra-root>/specs/SPEC_project-constitution.md`. Small projects MAY use
a section of `SPEC_project-core.md` or an accepted inline rule under
`## Rules` on `<mra-root>/README.md`. An optional `AGENTS.md` references
the constitution and cannot replace it.

### 6.3 Add On Demand

Create the conventional folder in section 5 with the first document of
each type to keep links stable as the tree grows. A document directly
under `<mra-root>/` is also valid and earns no warning (11.1.1).
Create `_archive/` with the first retired artifact that needs it (10).

Keep claims, reasons and relevant conditions in MRA documents. Prefer prose
or inline text diagrams. Store new standalone artwork, publication sources,
supporting media and raw evidence with the work that owns them outside the
MRA root. No particular external directory is required. Existing referenced
illustrations may remain where moving them would disrupt consumers or
history. They carry no independent authority and MUST NOT be needed to
interpret a record. Archive requirements still apply (section 10).

### 6.4 Optional Capabilities

Universal MRA works with Markdown alone. Projects choose any add-ons.

| Capability | Status | Requires |
|---|---|---|
| MRA governance: folders, taxonomy, frontmatter, authority, named defaults, archive, promotion | **universal** | Markdown only |
| Agent adapter (`AGENTS.md`) | optional | an AI agent |
| Schema declaration (`mra-schema.yml`) | optional | a text editor |
| Validation and catalog tooling | optional | external tooling |
| Generated catalog (`INDEX.md`) | optional | the tooling |
| External workflow or knowledge-graph integration | optional | the external system |
| Generated external projections or exports | optional | a named consumer |
| Cross-project federation | optional, future | a named consumer |
No optional capability may become a conformance prerequisite or weaken a
universal rule.
prerequisite, and no optional capability may weaken a universal rule.

## 7. Change Packages

A small proposal MAY be a single file such as
`<mra-root>/proposals/PROPOSAL_minor-tweak.md`. A major proposal SHOULD
use a change package such as `<mra-root>/proposals/PROPOSAL_search-redesign/`.

| File | `type:` | Required? | Purpose |
|---|---|---|---|
| `proposal.md` | `proposal` | yes | Motivation, scope, non-goals, risks, success criteria |
| `design.md` | `design` | optional | Technical approach |
| `spec-delta.md` | `spec-delta` | optional | ADDED / MODIFIED / REMOVED changes against current specs |
| `evidence.md` | `evidence` | optional | Supporting research, experiments, or external sources |
| `checklist.md` | `checklist` | optional | Durable implementation steps worth preserving |
| `implementation-review.md` | `implementation-review` | optional | What an implementation pass built, deferred, and left open |

Children MUST carry `parent: <package id>`. Discovery through the parent
exempts them from `description` (11.7).

On acceptance:

1. Merge any `spec-delta.md` into the relevant `SPEC_` files. Living specs
   describe current intent. Only change packages use deltas.
2. Record consequential choices in new decisions under `decisions/`.
   Supersede accepted decisions in place (port exception in 11.2.2).
3. Create or update the affected guides.
4. Move the accepted proposal or package to `<mra-root>/_archive/proposals/`
   with tombstone frontmatter and required sections (10).

## 8. Plans, Playbooks, and Execution Scratchpads

| Artifact | Lives where | Lifecycle | Answers |
|---|---|---|---|
| Execution scratchpad | Tool or editor session | ephemeral | How will I do this task now? |
| `PLAN_` | `<mra-root>/plans/` | durable, time-bounded | What are we doing, in what order, by when? |
| `PLAYBOOK_` | `<mra-root>/playbooks/` | durable, evergreen | How do we approach this repeatable class of work? |

Name playbooks by subject, for example `PLAYBOOK_deploy-rollback.md`.
They cover development, operations, recovery and platform-neutral
procedures for humans and agents.

By default, leave tool-generated scratchpads uncommitted. Distill only
checklists worth rereading, auditing or resuming across sessions. Put them
in `<mra-root>/proposals/<change-id>/checklist.md` for a change package
or in the relevant plan or playbook.

Track long sessions through atomic Git commits, editor context or
temporary scratchpads in ignored tool directories. Keep platform wrappers,
adapters, agent skills and runtime files in tool-owned locations (20.2).

## 9. Promotion Paths

Promote durable content explicitly when its role changes.

| Starting artifact | When promoted | Promotes to |
|---|---|---|
| `PROPOSAL_` single file | accepted | spec update, new `DECISION_NNNN-`, architecture update, playbook, or reference |
| `PROPOSAL_*/` change package | accepted | merged specs, new decisions, guide updates; package archived |
| `RESEARCH_` | adopted as doctrine | spec, architecture, `DECISION_NNNN-`, playbook, reference, or archive |
| `EXPERIMENT_YYYY-MM-DD_` | actionable evidence | `DECISION_NNNN-`, spec update, or archived lesson |
| `PLAN_` | reusable pattern discovered | `PLAYBOOK_` |
| `PLAYBOOK_` | universalized across repositories | shared cross-repo playbook or profile |
| any non-decision artifact | superseded, adopted, rejected, abandoned, obsolete | `_archive/<folder>/` (or `_archive/` for root files) with tombstone |

Completion alone does not retire a plan or experiment. A `done` plan and a
`complete` experiment continue to inform until retired (sections 11.3, 12.1).

Folders reflect current authority. Once a spec, architecture or accepted
decision incorporates a proposal or research finding, the source SHOULD NOT
remain the routing authority. Archive it as adopted or superseded by default.
Keep it active only for ongoing exploration, clearly marked non-binding.

## 10. Archive and Supersession Doctrine

Mirror each original folder under `<mra-root>/_archive/` to preserve origin.
For example, archive `research/` in `_archive/research/` and `specs/` in
`_archive/specs/`. Archive root-level documents directly in `_archive/`.

Never archive numbered decisions. Later decisions supersede accepted ones
in place in `<mra-root>/decisions/`.

### 10.1 Tombstone Frontmatter

Archived docs MUST use tombstone frontmatter. The standard pattern is:

```yaml
---
title: <original title>
type: <original type>
system: <system>
status: archived
archived_date: <YYYY-MM-DD>
archived_reason: adopted | superseded | rejected | abandoned | obsolete
original_status: <original status>
original_path: <original path>
superseded_by:
  - <doc-id>
---
```

Archived records, including adopted ones, require `superseded_by` when a
successor exists. Reserve `adopted_by` for active provenance.
During a port, preserve `original_path` and `original_status` exactly.
Update `superseded_by` and links to live successors to their new IDs and
paths.

### 10.2 Required Archive Sections

Every archived MRA document MUST expose:

```markdown
## Why Archived
## What We Learned
## Do Not Repeat
## Successor
```

The preserved original body MAY follow those sections. In addition, a project
MAY record a concise one-line lesson under `## Lessons` on
`<mra-root>/README.md`.

### 10.3 Archive Search Rule

Before proposing a major architectural direction, new spec, or significant
refactor, search `<mra-root>/_archive/` (and `## Lessons` on
`<mra-root>/README.md` when present) for prior related work. If similar work
was rejected, superseded, or abandoned, read its tombstone and `Do Not Repeat`
section before proceeding.

### 10.4 Retention

- Superseded docs are not deleted; they move to `_archive/` with tombstone
  frontmatter.
- Un-tombstoned files in `_archive/` are a defect. Keep original exhibits
  outside the MRA root. Record the finding, limitations and locator in the
  tombstone. Where exact reproduction matters, identify the preserved version
  and record its digest or cite its immutable manifest. Preserve original
  bytes when moving evidence.
- Decisions (`DECISION_NNNN-`) are exempt from the move.
- A doc may be unarchived if circumstances change; Git preserves the history.
- Long-term deletion is allowed only after the lesson has been absorbed into a
  spec, decision, playbook, or reference and the artifact has not been
  consulted for years.

## 11. Document Taxonomy and Lifecycle

### 11.1 Naming

Each baseline type has one `type:` value, prefix and conventional folder.

| Type (`type:`) | Prefix / grammar | Conventional folder | Example |
|---|---|---|---|
| `spec` | `SPEC_<slug>.md` | `specs/` | `SPEC_mra.md` |
| `decision` | `DECISION_<NNNN>-<slug>.md` (4 ASCII digits + non-empty slug) | `decisions/` | `DECISION_0001-adopt-mra.md` |
| `architecture` | `ARCH_<slug>.md` | `architecture/` | `ARCH_system-overview.md` |
| `plan` | `PLAN_<slug>.md` | `plans/` | `PLAN_q2-mvp.md` |
| `playbook` | `PLAYBOOK_<slug>.md` | `playbooks/` | `PLAYBOOK_deploy-rollback.md` |
| `reference` | `REF_<slug>.md` | `reference/` | `REF_api-surface.md`, `REF_glossary.md` |
| `proposal` | `PROPOSAL_<slug>.md` or `PROPOSAL_<slug>/` | `proposals/` | `PROPOSAL_search-redesign.md` |
| `research` | `RESEARCH_<slug>.md` | `research/` | `RESEARCH_caching-options.md` |
| `experiment` | `EXPERIMENT_<YYYY-MM-DD>_<slug>.md` (valid ISO-8601 date + non-empty slug) | `experiments/` | `EXPERIMENT_2026-06-07_cache-bakeoff.md` |

Glossaries conventionally use `REF_glossary.md` or `REF_glossary-<domain>.md`.
The name is neither reserved nor separately validated.

Keep versions in frontmatter unless part of a concept name or accepted
decision title.

### 11.1.1 Filename, Folder, and Type

Classify documents in this order.

1. **Frontmatter.** `type:` determines the document's type even when copied.
2. **Filename.** Names MUST match the grammar in 11.1 wherever defined,
   including decision numbers, experiment dates and required slugs.
   A missing prefix, malformed name or prefix implying the wrong type
   is a conformance error.
   Exempt files are `README.md`, `INDEX.md`, `mra-schema.md` (11.6),
   change-package children (7) and numbered spec sections (11.4).
3. **Folder.** Documents SHOULD live in their type's folder or directly at
   the MRA root. Prefer the type folder from the first file (6.3). Root
   and neutral locations (such as the canonical source's `mra/standard/`)
   are valid without warnings. Only a folder assigned to a different type,
   such as `playbooks/` for a spec, SHOULD trigger a warning, never a
   conformance error. Treat locally shared folders as sets of allowed types.

Change packages, navigation files, `mra-schema.md`, folder-promoted spec
sections and flat vendored files under `_standard/` (22.3) are exempt
from folder warnings. Their metadata checks still apply.

Authority depends on `type:` and `status:` together (12, including the
project page exception). A filename or folder alone confers none.

### 11.1.2 Document Identity

A document ID (`<doc-id>`) is its filename without `.md`, for example
`SPEC_mra` or `DECISION_0001-adopt-mra`.

- IDs MUST be unique **case-insensitively** across the MRA root, including
  `_archive/` and `_standard/`.
- A folder-promoted spec takes its folder name (`SPEC_<name>`) as its ID
  even though its index is `README.md` (11.4).
- Navigation files (`README.md`, `INDEX.md`), numbered spec sections and
  change-package files listed in section 7 are exempt from global
  uniqueness. Identify sections and package files within their parent.
- Frontmatter relationship fields (`related`, `supersedes`, `superseded_by`,
  `superseded_by_on_accept`, `adopted_by`, `derived_from`, and similar edges)
  reference documents by their identity. Cite code, data, publications and
  runtime outputs in prose or a declared local field (11.6, 13.2). Preserve
  `original_path` as a historical fact.

### 11.2 Universal Frontmatter

Always supply `title`, `type`, `system` and `status` (11.5). The example
includes optional and conditional fields. See sections 7, 10 and 11.5
for type-specific requirements, 11.7 for descriptions and 11.8 for dates.

```yaml
---
title: "<Human-readable title>"
type: <spec|decision|architecture|plan|playbook|reference
       |proposal|design|spec-delta|evidence|checklist|implementation-review
       |research|experiment>
system: <repository-defined namespace slug>
status: <status>
description: "<One sentence, see 11.7>"
date: <YYYY-MM-DD>
amended: <YYYY-MM-DD>
reviewed_on: <YYYY-MM-DD>
review_after: <YYYY-MM-DD>
version: <optional>
visibility: <public|internal|restricted>
supersedes: <doc-id or list>
superseded_by: <doc-id or list>
superseded_by_on_accept: <doc-id or list>
adopted_by: <doc-id or list>
derived_from: <doc-id or list>
related:
  - <doc-id>
tags:
  - <tag>
---
```

#### 11.2.1 System Namespaces

`system` is a stable lowercase slug identifying the owning subsystem,
product or team. Use it for routing and filtering. It conveys neither
lifecycle nor authority.

Each repository chooses its slugs (for example `app`, `api`, `web` or
`shared`). MRA reserves none and RECOMMENDS `mra` for governance.
A single-system project MAY use one slug throughout.

Any slug is valid unless the project closes its vocabulary. It MAY do so
with `systems.open: false` (11.6). Vendored files under
`_standard/` are exempt from local vocabulary checks (22.3). A closed
vocabulary needs `mra` only if project documents use `system: mra`.

#### 11.2.2 The Decision Family

Consequential engineering and governance choices share one sequence in
`decisions/`. Use `DECISION_NNNN-<slug>.md`, `type: decision` and
`proposed -> accepted -> superseded`. Never archive decisions (10).

- **Numbering.** Use four ASCII digits. Never reuse a number. When porting
  pre-0.4.0 decisions, retain existing `NNNN-` ADR numbers. Assign former
  unnumbered `DEC_` records the next free numbers in acceptance-date order.
- **Immutability and the narrow porting exception:** Decisions once accepted
  (including superseded decisions) are immutable: supersede with a new
  decision, never edit their substance. The sole exception is a version port of
  the MRA standard, which MAY repair filenames, `type:` values, Markdown
  relative link targets, and machine-readable document-identity reference
  fields (`related`, `supersedes`, `superseded_by`, `superseded_by_on_accept`,
  `adopted_by`, `derived_from`, `parent`) in decisions once accepted. In
  the same recorded port an adopter MAY normalize the case of `type` and
  `status` to canonical tokens without changing meaning and MAY fill a
  missing `date` by copying an unambiguous ISO calendar date explicitly
  stated in the body as the document's creation date. An approval date
  alone is insufficient (11.8). No other repairs are permitted.
  Link labels, titles, historical paths (`original_path`),
  versioned citations, body prose, and `amended:` MUST stay untouched. Every
  such port MUST be recorded by one new accepted decision in the repository
  documenting the mapping and repairs.
- **Overtaking a spec.** A decision overtaking project spec text within
  its authority names the passage and when the spec will absorb it.
  Until then the accepted decision wins. Fixed MRA text still binds.

Relationship fields distinguish these cases.

- `supersedes` / `superseded_by` record completed replacement.
- `superseded_by_on_accept` replaces a precursor only when its successor
  becomes `accepted` or `active`.
- `adopted_by` lists the authorities incorporating a guess that remains
  active as provenance.
- `derived_from` cites research, review input or evidence.

During adoption, missing optional fields on existing documents do not
automatically signal errors.

### 11.3 Status Vocabulary

| Type | Valid statuses |
|---|---|
| `spec` | `draft` or `proposed` or `iterating` -> `active` -> `superseded` -> `archived` |
| `decision` | `proposed` -> `accepted` -> `superseded` |
| `architecture` | `draft` or `iterating` -> `active` -> `superseded` -> `archived` |
| `plan` | `draft` -> `active` -> `done` or `abandoned` -> `archived` |
| `playbook` | `draft` -> `active` -> `superseded` -> `archived` |
| `reference` | `draft` -> `active` or `living` -> `superseded` -> `archived` |
| `proposal` | `draft` -> `accepted` or `rejected` -> `archived` |
| Change-package child | `draft` -> `accepted` or `rejected` -> `archived` |
| `research` | `working-draft` or `draft` -> `active` or `adopted-source` or `superseded` -> `archived` |
| `experiment` | `planned` -> `running` -> `complete` or `abandoned` -> `archived` |

A `done` plan or `complete` experiment may remain in place as evidence (9).

A `proposed` spec awaits explicit acceptance. An `iterating` spec governs
an experimental or early-adoption scope where changes are expected.
An `iterating` architecture guides in the same circumstances (12.1).

For research, `active` marks a current finding or position that no rule
or guide has adopted. `adopted-source` preserves the source after
promotion.

A repository MAY add statuses to a type through its schema declaration
(section 11.6). It MUST NOT remove statuses this table defines.

### 11.4 Spec Folder Pattern

Split a spec along conceptual boundaries. Length alone is insufficient.
Consider a folder when stable subdomains can stand alone, maintainers or
tools edit sections concurrently, or readers usually need only part.

```text
<mra-root>/specs/SPEC_search/
+-- README.md
+-- 01-data-model.md
+-- 02-matching.md
`-- 03-evolution.md
```

Here `SPEC_search` identifies the spec, `README.md` indexes it and numbered
sections have local identities (11.1.2).

### 11.5 Metadata Layers

MRA frontmatter is layered. Every key belongs to exactly one layer.

| Layer | Contents | Required? | Owned by |
|---|---|---|---|
| 1. Universal core | `title`, `type`, `system`, `status` | always | MRA |
| 2. Optional standard | `description`, `date`, `amended`, `reviewed_on`, `review_after`, `version`, `visibility`, `tags`, `related`, `supersedes`, `superseded_by`, `superseded_by_on_accept`, `adopted_by`, `derived_from` | never by the core; sections 11.7 and 11.8 require some of them for some document classes | MRA |
| 3. Artifact-type | keys defined for one `type`, such as `parent` on change-package children | per type | MRA, or the adopter for declared types |
| 4. Archive tombstone | `archived_date`, `archived_reason`, `original_status`, `original_path`, and a supersession edge when a successor exists | required of archived docs (10.1); meaningless elsewhere | MRA |
| 5. Declared extension | any key the repository declares (section 11.6) | never | the adopter |
| 6. Unknown | anything else | n/a | nobody |

Declaring an extension distinguishes intentional local fields from typos
without requiring an upstream schema change. In adoption/report mode a
validator MUST report unknown keys and MUST NOT fail on them. Only an
explicitly selected strict profile MAY treat them as errors.

### 11.6 Schema Declaration

A repository MAY declare extensions in `<mra-root>/mra-schema.yml`,
the canonical path. Use plain, text-editable YAML with `mra_schema: 1`.
The declaration travels with the tree and supports offline validation
without an external system, network, AI runtime or build step.

Without a declaration, validate against the baseline alone. Markdown-only
trees MAY use the first fenced YAML block in
`<mra-root>/reference/REF_mra-schema.md` or `<mra-root>/mra-schema.md`.
Where both forms exist, `mra-schema.yml` wins.

A declaration MAY add or specify:

- Types with prefixes, folders, lifecycles and fields.
- Fields with owners and stated meanings.
- Additional statuses for existing types.
- Open or closed `system` vocabularies.
- Narrow exemptions from `description` coverage (11.7).

A declaration MUST NOT:

- remove or redefine a universal core requirement (section 11.5, layer 1);
- remove a baseline status from a type's lifecycle;
- override a core type's authority verb, durability, or never-archive
  semantics;
- exempt files from frontmatter, link, identity, or archive-tombstone rules. In
  schema format v1, exemptions apply to `description` coverage only;
- weaken the archive doctrine of section 10.

A declaration describes local usage and governs only its extensions.
This spec wins any conflict with the MUST NOT list above.

### 11.7 Descriptions

Active, durable, discoverable documents MUST carry a one-sentence
`description:` in frontmatter. In plain present-tense text, state the
purpose or question answered. Repeating the title alone fails. Readers
and tools should be able to select records from a tree, catalog or export
without opening them.

The following are exempt:

- `README.md`, generated indexes, templates and generated catalog entries.
- Change-package children, discovered through their parent.
- Documents inactive for their type.
- Archived records, described by `archived_reason` and section 10.2.

Repositories MAY declare narrow exemptions for specific existing paths
(11.6), such as immutable records predating this requirement or temporary
migration exclusions. They never relax requirements for new documents.

Until the repository declares migration complete, a validator MUST report
missing descriptions as warnings.

### 11.8 Freshness

Four optional fields with four distinct meanings. All are ISO-8601 calendar
dates (`YYYY-MM-DD`).

| Field | Meaning | Changes when |
|---|---|---|
| `date` | the document was created | never |
| `amended` | the last **substantive** amendment | content changes meaningfully; typo, formatting, and narrow port-repair changes do not qualify |
| `reviewed_on` | a reviewer last confirmed the document is still accurate | a review happens, whether or not anything changed |
| `review_after` | the date after which the document SHOULD be presumed stale until reviewed | set deliberately, per document |

Only `reviewed_on` attests to continued accuracy. `amended` records a
substantive change. Review is owed only where relying on stale information
could cost something. Staleness is never a status.

Active durable documents SHOULD carry `date`. Documents changed after
publication SHOULD carry `amended`. Optional review dates are especially
useful for references and playbooks.

Git history MAY support or contradict frontmatter but MUST NOT be the
only source. Copies, exports, bundles and snapshots travel without it.
Freshness metadata MUST NOT be fabricated. Omit `reviewed_on` without
an actual review and `amended` without substantive change.

Map legacy `created` to `date` and `updated` to `amended`. Neither legacy
key is an MRA field.

### 11.9 Generated Catalogs

A repository MAY generate an exhaustive MRA catalog, conventionally
`<mra-root>/INDEX.md`. It aids discovery, carries no authority, never
replaces a curated README (15) and cannot change a document's authority
by including or omitting it.

Generators MUST label output as generated, MUST NOT overwrite a curated
README and MUST work without one, omitting links to a missing README.
They SHOULD produce identical bytes for an unchanged tree by sorting
POSIX relative paths in deterministic, OS-independent UTF-8 code-point order.

Regenerate the catalog to change it. It reflects the tree at generation
time and has no independent history. Omit all freshness metadata (11.8).
A validator MAY warn about missing `date`. Leave it absent.

## 12. Authority Ordering

MRA uses two authority orders.

Reality order, descriptive:

1. Source code and tests.
2. Active specs.
3. Accepted decisions.

Normative order, prescriptive:

1. Accepted decisions.
2. Active specs (including constitution specs and accepted inline rules on
   `<mra-root>/README.md` when present).
3. Tests.
4. Code.

Accepting a rule does not show that the work conforms to it. Conformance is
unverified until checked against code, tests, or direct observation.

Never hide a conflict among code, tests, rules, documents or evidence,
or silently choose a side.

Record the conflict and its settlement point (release, milestone or
remediation point) where the project requires. Settle it by the project's
deadline. Update code or tests, amend the spec or accept
a new decision documenting the divergence. Section 12.6 gives the defaults
**Where to record a conflict** and **When to settle a conflict**.

For conflicts with fixed MRA text, record locally. Reporting upstream is
optional. Leave `_standard/` unchanged (22.4). Bring the work into
conformance or adopt a release that resolves the conflict.

### 12.1 Authority Verbs

Each kind assigns one obligation to every reader. Below Rules, the
kinds have no single ranking.

| Kind | Verb | Obligation | Documents |
|---|---|---|---|
| **Rule** | **binds** | You MUST comply. Record and settle any conflict (section 12). | accepted decisions (`DECISION_NNNN-`), active specs (`SPEC_`) including constitution specs, and accepted inline rules under `## Rules` on `<mra-root>/README.md` |
| **Guide** | **guides** | You SHOULD follow it. Deviation is a judgement call that SHOULD be stated, not a violation. | `ARCH_`, `PLAN_`, `PLAYBOOK_`, active/living `REF_` (including `_standard/README.md`) |
| **Guess** | **informs** | Evidence and argument only. MUST NOT be cited as authority. | `PROPOSAL_` and change-package children, `RESEARCH_`, `EXPERIMENT_YYYY-MM-DD_` |
| **Lesson** | **warns** | Records a retired path. Does NOT govern current behavior; consult before reviving it. | superseded, rejected, abandoned, or archived documents, including tombstones |

Only **binds** creates an obligation whose violation is a defect.

Authority depends on `type` and `status` together. Prefix, folder and tone
confer none. A type carries its usual verb only while active for that type.

- Pre-active states (`draft`, `proposed`, `working-draft`, `planned`) inform.
- Retired states (`superseded`, `rejected`, `abandoned`, `archived`) warn.
- A `done` plan informs as execution history. A `complete` experiment
  continues to inform.
- `iterating` is active. An iterating spec binds within its named scope
  only. Iterating architecture guides.

Quotations, summaries and diagrams cannot increase a source's authority.
A rule requires explicit acceptance. See 13.2 for external citations.

**Project page exception.** Only an `active` or `living` project
`<mra-root>/README.md` assigns kinds by heading. The bundled
`_standard/README.md` always **guides**.

- Under `## Rules`, only list items recording acceptance under the
  applicable process bind (for example `- Accepted 2026-12-01: ...`).
  Prose, placeholders, unmarked bullets and links establish no rule.
  Link targets retain their own authority.
- Entries under `## Guides`, `## Guesses` and `## Lessons` carry those kinds.
- Accepted inline rules rank with active project specs, below accepted
  decisions in ordinary conflicts. Named default overrides follow 12.6.

### 12.2 Architecture Is Descriptive

Architecture documents (`ARCH_`) guide. If one contradicts an active spec
or accepted decision, the spec or decision wins and the architecture
document MUST be amended. An architectural rule binds only after promotion
to a spec or decision under section 9.

### 12.3 Guides Do Not Outrank Rules

Any guide contradicting an active spec or accepted decision is defective,
regardless of operational convenience.

### 12.4 Guesses Have Zero Binding Force

Guesses inform. Silence, missing answers and unchallenged drafts leave
acceptance pending. Reading, citing, recommending or implementing a guess
cannot give it authority. Only explicit promotion (9) can. Declining its
recommendation violates no rule.

### 12.5 Lessons Warn

Tombstones and superseded decisions warn against regression. They MUST NOT
be cited as authority. Search the archive (10.3) before reviving a path.

### 12.6 Fixed Rules and Named Defaults

Every normative statement in this specification is **fixed** unless
explicitly marked as a **default**. Projects cannot change fixed rules.
Each default applies wherever project rules are silent. This distinction
gives no authority to examples or guidance in playbooks and references.

The four names below exclude the prefix "Default:".

- **Default: Who accepts a rule.** The actor or group empowered to make
  governance decisions for the repository may accept a project rule.
- **Default: What counts as acceptance.** Acceptance requires explicit assent
  to identifiable rule text by the accepting role. Setting a rule's status to
  `accepted` or `active`, or adding a list item under `## Rules` on
  `<mra-root>/README.md` that states its acceptance (for example
  `- Accepted 2026-12-01: ...`), records acceptance.
- **Default: When to settle a conflict.** Resolve a conflict with a rule before
  approving the affected work for use or completion; if discovered afterward,
  record a named remediation point and resolve it by that point. Resolve any
  other recorded conflict by a named release or, for work without releases, by
  a named milestone.
- **Default: Where to record a conflict.** In the affected work's record or
  linked from it, or in any Guess (for example a line under `## Guesses` on
  `<mra-root>/README.md`) when no work record exists yet, linking it once a
  work record exists.

**Overriding a default.** A project MAY override any named default with an
accepted project rule (an accepted `DECISION_` file, an active `SPEC_`, or an
accepted inline rule under `## Rules` on `<mra-root>/README.md`) that quotes
the default's exact name (such as `Who accepts a rule`). A first override may
be an accepted `DECISION_` file; no `<mra-root>/README.md` is required. A
`proposed` decision or an `iterating` spec MUST NOT override a named default
(an `iterating` spec still binds within its named scope under section 12.1). If
an accepted project rule addresses the same matter as a named default without
quoting its exact name (for example a pre-0.4.0 decision carried through a
port), the rule still binds and the missing name is a defect to repair with a
new record.

**Authority, succession, and conflicts among overrides.** Every override,
replacement, and withdrawal MUST be explicitly accepted under the acceptance
process already in force, by the authority already empowered over everything
the change covers. Only one override may be in force per default; that single
override MAY assign roles or rules by scope. A replacement MUST identify the
override it supersedes, and an override established by a `DECISION_` MAY be
replaced or withdrawn only by a `DECISION_` (otherwise ordinary precedence
applies). An accepted withdrawal restores the standard default unless it names
a replacement. If two accepted records claim the same default without clear
succession, report the conflict and apply the last unambiguous valid override,
or the standard default if there was none. A project that delegates acceptance
for a scope does so by overriding **Who accepts a rule**; MRA defines no
separate delegation machinery.

**Fixed floor.** An override MAY vary who accepts, how acceptance is recorded,
which conflicts stop work versus ride (including differently by phase), and
where conflicts are recorded. An override MUST NOT weaken fixed rules:
acceptance remains explicit, conflicts are never hidden or quietly chosen, and
every carried conflict names the point by which it is settled.

## 13. Markdown Dialect

Repo docs use GitHub Flavored Markdown and relative links.

Allowed:

- `[text](relative/path.md)`
- `![alt](relative/path.png)`
- GFM alert syntax
- YAML frontmatter
- Text diagram markup such as Mermaid

Forbidden in repo-owned MRA files:

- `[[wikilinks]]`
- `![[embeds]]`
- Dataview queries
- Obsidian Bases queries

A diagram's canonical form is text. An image is paired with its meaning in
words.

Any editor or workbench MAY be used as an editing surface, but saved repo files
MUST remain GFM-compatible.

### 13.1 Filesystem and Cross-OS Portability

An MRA tree MUST remain portable across Linux, macOS, and Windows checkouts:

- **Encoding:** Files SHOULD be UTF-8 without BOM; release bundle files MUST be
  UTF-8 without BOM.
- **Line endings:** Release bundle files MUST use LF (`\n`) as committed.
  Readers and tools SHOULD accept both LF and CRLF; adopting repositories
  SHOULD limit forced text conversion to known text paths, for example
  `mra/**/*.md text eol=lf` and `mra/mra-schema.yml text eol=lf` in
  `.gitattributes`. Adjust both paths for `docs/mra/`. Protect byte-sensitive
  files from conversion by broader or nested rules.
- **Path separators:** All Markdown links, frontmatter path fields (such as
  `original_path`), manifests, and schema paths MUST use forward slashes (`/`),
  never backslashes (`\`).
- **Case sensitivity:** Relative links MUST match exact filename case so they
  resolve on case-sensitive filesystems. Fixed names (`README.md`, `INDEX.md`,
  `mra-schema.yml`) are case-exact. No two paths under `<mra-root>/` MAY differ
  only by case.
- **Portable filenames:** Filenames under `<mra-root>/` MUST use portable ASCII
  characters (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`), MUST NOT contain
  `< > : " / \ | ? *`, trailing dots or spaces, or Windows reserved device
  names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`), and SHOULD
  keep paths concise.
- **No committed symlinks:** An MRA tree MUST NOT contain committed Git
  symlinks, which fail on default Windows checkouts. External workbenches may
  link to `<mra-root>/` from outside the repository (section 17).

### 13.2 Citing Sources

A citation relied on for a claim MUST state the claim it supports and enough
information to find the source. A document outside the repository binds nothing
by itself; a rule that relies on one states the obligation in its own words or
names a fixed, identified version of the source.

Repository-relative Markdown links, including images, MUST resolve at the
written path and case in a clean checkout of the same revision. Check links
outside the MRA root in the full checkout. The MRA text MUST still make
sense when copied alone (2.1). The closed release bundle has stricter rules
(22.3). For unavailable paths, including local outputs and files from other
revisions or repositories, cite the path as inline code with the supported
claim and a run ID, revision, digest or equivalent locator.

## 14. Content Safety and Publication Boundary

Assume every contributor or tool can search, read and quote MRA.
Keep anything unsuitable for that exposure out of `<mra-root>/`.

- Never store credentials, tokens, API secrets, private keys, or recovery
  phrases in MRA.
- Never commit raw AI transcripts to MRA without distillation and review.
- Sensitive operational details live in `<mra-root>/playbooks/` only when the
  repo's visibility permits it.
- Nothing in `<mra-root>/` should be assumed secret. If credentials or
  sensitive data appear there, flag it as a defect.

For public repos, treat `<mra-root>/` as publishable by default. For private
repos, MRA may contain strategy, vendor analysis, and internal roadmaps; use
optional frontmatter `visibility: public | internal | restricted` to signal
handling expectations.

A digest verifies byte identity only. A citation, filename or exhibit may
itself reveal sensitive information. Moving a file outside MRA does not
restrict access to it in a public repository.

`SECURITY.md` remains a conventional root file. Operational security playbooks
may live in `<mra-root>/playbooks/` when safe.

## 15. README Division of Labor

| File | Required? | Audience | Content |
|---|---|---|---|
| `README.md` | conventional | External and first-time visitors | Project overview, install, run, licence, and a recommended link to `<mra-root>/README.md` when it exists, otherwise `<mra-root>/_standard/README.md` (and `AGENTS.md` if used) |
| `<mra-root>/README.md` | optional | Internal contributors and tools | Curated project map and optional headed sections (`Rules`, `Guides`, `Guesses`, `Lessons`) carrying their own kinds (`type: reference`, section 12.1) |
| `<mra-root>/_standard/README.md` | bundled | Any reader of the standard | Read-only quick entry summarizing MRA; always **guides**, never governs |
| `<mra-root>/INDEX.md` | optional | Internal contributors and tools | Generated exhaustive catalog: what exists, mechanically (section 11.9) |

An adopter's optional `<mra-root>/README.md` carries `type: reference`. Link to
`_standard/REF_mra-release.md` without repeating its version. The canonical
source has no vendored notice. When an entry gains its own file, replace
the entry with a link.

The hand-written map selects what matters. The generated catalog lists
what exists. They MUST NOT be merged. If both exist, the map SHOULD link
to the catalog.

## 16. User-Facing Documentation

MRA coexists with conventional documentation frameworks.

| Framework / convention | Relationship to MRA |
|---|---|
| MkDocs | `docs/` may remain its source folder |
| Docusaurus | `docs/` may remain its content root |
| GitHub Pages | `/docs` deployment remains available |
| Sphinx | `docs/` or `docs/source/` remains user-facing |
| Diataxis | Organizes user-facing docs; MRA organizes governance |

Community-standard root files remain at the root:

- `README.md`
- `AGENTS.md` (optional)
- `LICENSE`
- `CONTRIBUTING.md`
- `CHANGELOG.md`
- `CODE_OF_CONDUCT.md`
- `SECURITY.md`
- `SUPPORT.md`
- `.github/`

MRA does not absorb these files.

## 17. External Editing Workbenches

External workbenches may link to multiple repositories' MRA roots for
navigation. Never commit symlinks inside `<mra-root>/` (13.1). The
committed content remains repo-owned and GFM-compatible in any editor.
Keep private views, dashboards and indexes outside project repositories.

## 18. External Research and Knowledge Systems

MRA governs durable project knowledge regardless of source. External
research, multi-model synthesis and shared knowledge bases are optional
and have no authority over MRA.

- **Import.** Explicitly promote research products (9). Promoted specs,
  decisions and architecture evolve locally under MRA.
- **Share.** Distill cross-project research or playbooks into an external
  workspace or shared profile. Declare external types (such as pipeline
  rollups) and downstream fields in `mra-schema.yml` (11.6) and optional
  profiles. Leave MRA core unchanged.

## 19. Compatibility Profiles

MRA borrows patterns from adjacent frameworks without subordinating to them.

| Framework | Posture | What MRA borrows |
|---|---|---|
| OpenSpec | friendly peer | state/change separation, change packages, delta specs, archive lifecycle |
| Spec Kit | workflow-compatible | constitution concept as a spec, not an overloaded agent file |
| BMAD | upstream generator | negative lessons on sharding and persona ceremony; durable-output ingestion only |

### 19.1 OpenSpec Recognition Map

| OpenSpec concept | MRA |
|---|---|
| `openspec/specs/<capability>/spec.md` | `<mra-root>/specs/SPEC_<name>.md` or folder-promoted spec |
| `openspec/changes/<id>/` | `<mra-root>/proposals/PROPOSAL_<id>/` |
| `proposal.md` | `<mra-root>/proposals/PROPOSAL_<id>/proposal.md` |
| `tasks.md` | `checklist.md` only when durable |
| `ADDED / MODIFIED / REMOVED` | scoped to `spec-delta.md` inside change packages |
| `openspec/changes/archive/` | `<mra-root>/_archive/proposals/` with tombstones |
| tool-registered commands / adapters | optional root `AGENTS.md` and tool-owned adapter locations (section 20) |

### 19.2 Spec Kit Recognition Map

| Spec Kit artifact | MRA |
|---|---|
| Constitution | `<mra-root>/specs/SPEC_project-constitution.md` |
| Feature spec | `<mra-root>/specs/SPEC_*.md` or change-package `proposal.md` |
| Clarification | optional `evidence.md` inside a change package |
| Plan | change-package `design.md` or durable `<mra-root>/plans/PLAN_*.md` |
| Tasks | change-package `checklist.md` only when durable |
| Implementation session | tool-scoped; not committed by default |

### 19.3 BMAD Recognition Map

| BMAD artifact | MRA |
|---|---|
| PRD | candidate input for `SPEC_*.md` or a change package |
| architecture.md | `ARCH_*.md` or `<mra-root>/architecture/` |
| story files | usually ephemeral; promote only when durable |
| QA output | input for `<mra-root>/experiments/EXPERIMENT_YYYY-MM-DD_*` or decision/spec updates |
| Epic | `ROADMAP.md` entry or `PLAN_*.md` milestone |
| personas | optional playbooks; never required roles |

### 19.4 External Projection Posture

External representations of an MRA tree are generated, status-filtered
projections. Canon stays in MRA form. Imported records have no canonical
standing on arrival.

Exporters MUST label every projection as such and MUST map fields that
collide with reserved target keys instead of copying them. Watch `type`
and `status` especially. Status depends on type and conveys authority,
so treating it as a publication flag loses meaning.

These constraints apply only to exports. MRA adopts no external schema
or fields in place and includes no exporter.

## 20. AGENTS.md Baseline

Agents and instruction files are optional. Projects may direct agents
by other means. When projects use instruction files, the root `AGENTS.md`
serves as the agent operating contract outside MRA core. It SHOULD direct
agents to:

1. Read `<mra-root>/README.md` when present, otherwise
   `<mra-root>/_standard/README.md`.
2. Read any project constitution spec if present.
3. Read relevant `SPEC_*` documents.
4. Read referenced `DECISION_NNNN-*` documents.
5. Read relevant `PLAYBOOK_*` and `PLAN_*` documents.
6. Read relevant `ARCH_*` documents for context.
7. Search `<mra-root>/_archive/` before proposing major new architecture,
   specs, or refactors.

`AGENTS.md` SHOULD include:

- Authority ordering and the four kinds.
- Archive search rule.
- Execution scratchpad rule.
- Markdown/GFM rule.
- Decision immutability rule (including the narrow porting exception of section
  11.2.2).
- A reminder that guesses (`PROPOSAL_`, `RESEARCH_`, `EXPERIMENT_YYYY-MM-DD_`)
  are not binding.
- A reminder that secrets in MRA are defects.

### 20.1 Nested Instruction Files

Repositories MAY add nested instruction files. Each MAY refine local
build and test commands, context and conventions within its subtree.

Nested instructions MUST NOT redefine or silently weaken repository-wide
governance, including authority ordering, archive rules, immutability of
accepted decisions or safety boundaries set by the root file or active
specs. Only a repository-wide decision records a porting exception.
If a nested instruction appears to conflict, the root file and rules win.
The conflict MUST be reported.

### 20.2 Platform Neutrality

Platform-specific tool names, harness commands, and vendor-specific
instructions MUST NOT enter portable MRA doctrine. Express requirements in
terms of what must happen, not which tool does it. Platform bindings and
portable agent-skill packages (such as `SKILL.md` directories) live in
tool-owned adapter locations outside portable MRA doctrine, while durable,
actor-independent procedures live in `<mra-root>/playbooks/` as `PLAYBOOK_*`.

## 21. Glossary

| MRA term | Meaning |
|---|---|
| Rule | A statement that **binds**: active specs, accepted decisions, and accepted inline rules under `## Rules` on `<mra-root>/README.md` (sections 4.1, 12.1) |
| Guide | A statement that **guides**: architecture, plans, playbooks, and active/living references (sections 4.2, 12.1) |
| Guess | A statement that **informs**: proposals, research, and experiments; never binding (sections 4.3, 12.1) |
| Lesson | A statement that **warns**: tombstoned archive material, superseded decisions, and optional lesson lines (sections 4.4, 12.1) |
| Named default | One of the four specification defaults a project MAY override with an accepted rule quoting its exact name (section 12.6) |
| Change package | Folder-form proposal (`PROPOSAL_*/`) for a major change (section 7) |
| Adoption mode | Migration posture where optional frontmatter gaps do not fail immediately |
| Brownfield variant | `docs/mra/` root used when top-level `mra/` is not practical (section 3) |
| Workbench vault | Optional external note vault linking multiple project MRA folders (section 17) |
| Tombstone | Archive frontmatter and summary sections preserving why an artifact retired (section 10) |
| Authority verb | `binds`, `guides`, `informs`, or `warns` - what a document obliges every reader to do (section 12.1) |
| Metadata layer | One of the six frontmatter layers in section 11.5 |
| Schema declaration | `mra-schema.yml`, the repository's machine-readable extension declaration (section 11.6) |
| Extension field | A frontmatter key a repository declares and owns, outside the MRA standard layers |
| Generated catalog | An exhaustive machine-written index of the tree; a discovery aid, never authority (section 11.9) |
| Release bundle | An immutable, versioned, flat Markdown copy of the MRA standard vendored into `<mra-root>/_standard/` (section 22) |
| Decision family | The single numbered `DECISION_NNNN-` sequence (`type: decision`), immutable once accepted and superseded in place (section 11.2.2) |

## 22. Standalone Distribution and Versioning

An independent repository holds MRA's canonical source.

### 22.1 Versioning

- The standard version lives in `SPEC_mra` frontmatter (`version:`) and equals
  the release that carries it. This document is `0.6.0`.
- Releases before `1.0.0` are pre-releases and may be public. Version `1.0.0`
  is the first stable release.
- State **"What an adopter must do"** in one line in `REF_mra-release.md`,
  `CHANGELOG.md` and section 23. Most non-breaking releases say "Nothing."
- The standard, schema baseline and optional tools have independent
  versions. Only accepted spec changes can alter conformance.
- Validators MUST declare which standard versions they implement. Their
  baselines mirror this spec. Any discrepancy is a tool defect. This spec wins.

### 22.2 Offline availability is required

Adopters MUST be able to read their governing release offline from a
normal checkout. An upstream URL alone is insufficient.
Commit the immutable bundle or pin a Git submodule or subtree containing
only that bundle at `<mra-root>/_standard/`.

### 22.3 Release bundles

Each immutable, versioned bundle contains four Markdown files selected by an
explicit manifest and one generated Markdown notice.

- `README.md` - quick entry under 100 lines, advisory only
- `SPEC_mra.md` - binding specification
- `ARCH_mra.md` - workflow and graph guide
- `PLAYBOOK_mra-adoption.md` - adoption guide and starter templates
- `REF_mra-release.md` - generated release notice

A bundle MUST NOT include the source repository's own governance
(decisions, proposals or internal playbooks). All five files sit directly
in `_standard/` without subfolders and link only to committed bundle files.
ZIP entries start with `_standard/` so extraction into `<mra-root>/`
installs a self-contained bundle without overwriting the project `README.md`.

`REF_mra-release.md` alone identifies the governing release. It gives the
release, source commit, **"What an adopter must do"**, licence terms and
checksums for detecting edits to each other file, keyed by bare filename.
There is no separate version or pointer file.

**Installation.** Adopters MUST have at most one active installation per
MRA root, solely at `<mra-root>/_standard/` (`mra/_standard/` or
`docs/mra/_standard/`). In-place vendoring at the root is retired.
The canonical source keeps editable originals without a vendored copy.

- `_standard/` is reserved and read-only alongside `_archive/`. Project
  folders such as `specs/` and `decisions/` hold only project documents.
- Adopter-local `system:` vocabulary rules and folder-type placement checks do
  not apply to vendored files inside `_standard/`. Integrity is checked against
  `_standard/REF_mra-release.md`, and inbound links from project documents MUST
  resolve.
- A repository MUST NOT place its own documents inside `_standard/`, and MUST
  NOT commit multiple versioned standard copies under `_standard/`.
- The bundle's filename stems (`SPEC_mra`, `ARCH_mra`, `PLAYBOOK_mra-adoption`,
  `REF_mra-release`, and any future prefixed manifest entries) are reserved for
  the standard. An adopter MUST NOT use them for its own documents anywhere
  under the MRA root, including `_archive/`. The name `README.md` is reserved
  for the standard only inside `_standard/`.

### 22.4 Upgrades and local extension

Pin the version and review upgrades. Extend through local governance and
schema declarations (11.6). Never edit vendored files. Adopters MUST
treat any edited bundle as a fork. Optional compatibility profiles
distributed alongside the standard add declarations without changing
core requirements.

1. Compare installed committed blobs with the installed notice's checksums.
   Replacing mismatched files discards local edits.
2. Replace all of `<mra-root>/_standard/` in a commit containing
   only the standard update. Its diff shows the exact release changes.
   Read earlier wording offline with `git show <commit>^:<path>`.
3. Make local updates, including permitted port repairs (11.2.2), in
   follow-up commits.

For migrations needing both versions, work on a branch with a separate
checkout or untracked temporary copy. Never commit two active standards
to the default branch. Never archive old copies under `_archive/`. They
duplicate live IDs and remain available in Git and the immutable release.

Accepted decisions and specs SHOULD cite version and section alongside
the stable relative link (for example `SPEC_mra 0.4.0 section 22`) so
citations survive renumbering. Preserve versioned citations verbatim when
repairing relative links in accepted decisions during a port.

### 22.5 Names

The names "MRA" and "Mimros Repo Architecture" identify releases published from
the canonical source repository. The standard's licence grants no rights in
those names. A modified bundle is a fork (section 22.4) and MUST NOT be
distributed as an official MRA release.

## 23. Revision History

### 0.6.0 - 2026-12-22

**What an adopter must do:** Replace the complete `_standard/` bundle in its own commit. No local record changes are required for project succession.

- Add cross-project provenance to the architecture guide and a handoff
  procedure to the adoption playbook. Conformance rules are unchanged.

### 0.5.0 - 2026-12-12

**What an adopter must do:** Replace `_standard/` with the 0.5.0 bundle in its own commit, then review file attributes, media, archived evidence, links and document references where present.

- Protect binary and exact-byte evidence from automatic text conversion.
  Relative links and images must work in a clean checkout (13.1-13.2).
- Keep governing meaning and archive lessons in Markdown. Retire the
  suggestion to create `assets/`. Store new media and original exhibits
  with their owners. No new external layout or attachment field (6.3, 10, 14).
- Clarify required fields, document identities, and completed work. Permit
  case normalization and verbatim creation dates in recorded decision ports
  only (9, 11.1.2-11.3, 12.1).
- Allow public pre-releases before the first stable release (22.1).
  The five-file bundle, nine types and four named defaults are unchanged.

### 0.4.0 - 2026-11-29

**What an adopter must do:** Replace `mra/_standard/` with the flat 0.4.0
bundle (retiring any legacy in-place install) and port local files to the nine
0.4.0 prefixes; see the 0.3.1-to-0.4.0 porting note in the MRA source
repository.

Substantive changes:

- **Design principles and opening** (2). Replaced section 2 with the
  two-paragraph scientific-method opening and three sentences (Form, Coherence,
  Method) over nine one-word principles (Clarity, Simplicity, Independence;
  Identity, Meaning, System; Evidence, Flow, Memory). Retained section 2.1
  (The Standalone Contract) as the detail under Independence.
- **Four kinds; Three Pillars retired** (4, 12.1-12.5, 21). Replaced
  Directives, Mechanics, Frontier, and Memory with Rules, Guides, Guesses, and
  Lessons everywhere.
- **Nine-type 1-to-1-to-1 taxonomy** (5, 8, 11.1-11.3, 11.5). Replaced thirteen
  0.3.1 prefixes with nine whole-word prefixes mapping one-to-one with types
  and folders: `SPEC_`, `DECISION_NNNN-`, `ARCH_`, `PLAN_`, `PLAYBOOK_`,
  `REF_`, `PROPOSAL_`, `RESEARCH_`, `EXPERIMENT_YYYY-MM-DD_`. Folded `SKILL_`
  and `RUNBOOK_` into `PLAYBOOK_` (`playbooks/`), merged `GLOSS_` into `REF_`
  (`REF_glossary.md` by convention), merged `NNNN-` ADRs and `DEC_` into one
  numbered `DECISION_NNNN-` sequence, widened `RESEARCH_` to findings from
  study, review, and real use, and made filename grammar checks bidirectional
  (exempting navigation surfaces, `mra-schema.md`, package children, and
  folder-promoted spec sections).
- **Day-one flat `_standard/` and optional project page** (6.1, 6.3, 11.1.1,
  15, 22.3). Day one requires only a flat five-file Markdown bundle at
  `<mra-root>/_standard/` including a new quick entry page (`README.md`, under
  100 lines; guides, never governs). Removed `REF_mra-flat-bundle.md` from the
  bundle and retired legacy in-place vendoring. Prefixed release ZIP entries
  with `_standard/`. Made `<mra-root>/README.md` optional (`type: reference`,
  headed sections carrying their own kind, marked accepted inline rules at
  active project-spec precedence). Recommended placing project files in their
  type's folder from the first file while keeping direct `<mra-root>/` and
  neutral-folder placement valid without warning.
- **Four named defaults** (12.6). Defined fixed vs default statements and four
  named defaults (*Who accepts a rule*, *What counts as acceptance*, *When to
  settle a conflict*, *Where to record a conflict*) with explicit single-
  override succession and fixed-floor rules.
- **Authority, Flow, citing, and sibling-system rules** (11.2.2, 11.8, 12,
  12.1, 12.4, 13, 13.2). Reworded conflict handling for Principle 8 (Flow);
  added the two-sentence citing rule (13.2); added normative rules on derived
  authority, explicit acceptance, decisions overtaking specs, cost-based
  staleness review, text-canonical diagrams, and unverified conformance until
  observed.
- **Narrow porting exception and release action line** (10.1, 11.2.2, 20, 20.1,
  22.1, 22.4). Added the narrow exception letting a version port repair
  filenames, `type:` values, relative link targets, and machine-readable
  identity fields in decisions once accepted (with no `amended:`, recorded by
  one new decision). Added the fixed release line "What an adopter must do".
- **Actor independence** (6.1, 6.2, 8, 14, 15, 19.1, 20.2). Reworded sections
  that required an AI agent, updated the OpenSpec adapter mapping, and
  distinguished tool-owned agent-skill packages from `<mra-root>/playbooks/`.

### 0.3.1 - 2026-11-22

Editorial release. No requirement changes; a repository that conforms to
0.3.0 conforms to 0.3.1 unchanged.

Editorial changes:

- **Examples** (7, 11.1, 11.4). Replaced example file and folder names that
  were specific to one adopting repository with neutral ones, matching the
  examples the adoption playbook already uses.

### 0.3.0 - 2026-11-22

Default vendoring moved to `<mra-root>/_standard/`, core standard decoupled
from external sibling systems, and cross-OS portability made explicit.

Substantive changes:

- **Reserved `_standard/` folder** (3, 6.1, 11.1.2, 11.2.1, 22.2, 22.3).
  `<mra-root>/_standard/` is now the default location for a vendored release
  bundle, keeping project folders free of upstream files and decoupling closed
  `system:` vocabularies from read-only standard files. In-place vendoring
  remains a permitted legacy layout. Exactly one active standard installation
  is permitted per MRA root; versioned subfolders with a separate pointer are
  not used.
- **Upgrades and citations** (22.4). Defined dedicated-commit replacement for
  `_standard/`, branch-only handling for large side-by-side migrations, legacy
  in-place collision and orphan-removal checks, and versioned section citations
  for immutable documents.
- **Standalone decoupling** (2.1, 5, 6.4, 9, 11.1, 11.2, 11.3, 18, 19).
  Removed workspace-specific sibling-system references and the `ROLLUP_` /
  `type: rollup` artifact type from MRA core. Repositories using external
  workflow artifact types declare them in `mra-schema.yml` (section 11.6).
- **Document identity** (11.1.3). Explicitly defined `<doc-id>` as the
  case-insensitively unique filename stem across the MRA root, with stated
  exemptions for navigation surfaces and parent-scoped child files.
- **Cross-OS portability** (11.9, 13.1, 17). Added UTF-8 (no BOM), LF, forward
  slashes, exact link case, case-insensitive path uniqueness, portable ASCII
  filenames, no committed symlinks, and OS-independent catalog sort order.

Editorial changes:

- Converted all shipped documents to pure ASCII and replaced workspace-specific
  examples and historical citations with standalone text.

Compatibility notes:

- Existing in-place installations remain valid under the legacy layout.
- Any repository that uses `type: rollup` / `ROLLUP_` declares it in its local
  `mra-schema.yml` (section 11.6).

### 0.2.0 - 2026-11-22

First standalone baseline in the canonical MRA source repository.

Version numbering unified onto a single release line: pre-repository `v1`
(2026-06-05) is 0.1 and `v2` (2026-08-24) is 0.2; `1.0.0` is reserved for the
first public release.

Substantive changes:

- **Distribution** (22). Defined immutable, manifest-selected, Markdown-only
  release bundles with closed links, a generated release notice, checksum-first
  upgrades, and naming rules.

### 0.2 (v2) - 2026-08-24

Foundation revision establishing the standalone contract, layered metadata,
schema declarations, and authority verbs.

Substantive changes:

- **Standalone contract** (2.1). MRA core depends on no external system, agent
  platform, network access, or tooling.
- **Optional capabilities** (6.4). Universal governance separated from optional
  add-ons.
- **Change packages** (7). `implementation-review.md` added; change-package
  children carry `type:` and `parent:`.
- **Filename, folder, and type** (11.1.2). Explicit precedence; folder
  divergence is a warning, not an error.
- **System namespaces** (11.2.1). `system:` generalized to an open,
  repository-defined slug.
- **Decision family** (11.2.2). `DEC_` documents use `type: decision` and share
  the ADR lifecycle and never-archive rule.
- **Type vocabulary and lifecycles** (11.2, 11.3). Added `decision`,
  `glossary`, and change-package child types; added `iterating` to
  architecture, `active` to research, `draft` to runbooks.
- **Metadata layers and schema declaration** (11.5, 11.6). Six metadata layers;
  `mra-schema.yml` extends only and never weakens core rules.
- **Descriptions, freshness, and generated catalogs** (11.7-11.9). One-sentence
  descriptions required on active durable documents; `date`, `amended`,
  `reviewed_on`, `review_after` separated; generated catalogs are discovery
  aids, never authority.
- **Authority verbs** (12.1-12.5). Replaced the descending ladder with `binds`,
  `guides`, `informs`, and `warns`, derived from `type:` and `status:`.
- **README division of labor and agent instructions** (15, 20). Curated map and
  generated catalog stay separate; `AGENTS.md` is optional and platform-neutral.
- **Distribution** (22). Independent versioning, required offline availability,
  manifest-selected bundles, and deliberate upgrades.

### 0.1 (v1) - 2026-06-05

Initial active MRA specification establishing three pillars plus archive memory,
filename prefixes, frontmatter, and authority ordering.
