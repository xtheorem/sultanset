# Working on SultanSet

Start with the [project map](mra/README.md), the relevant engineering
records and [contributor checks](CONTRIBUTING.md). Use the repository
root for commands. The source ZIP described in the release notes has
a different Cargo workspace layout.

Preserve exact membership and the declared universe across layouts.
Account for the full domain when taking complements or counting results.
Keep retuning after construction under caller control. For representation
changes, use the [review playbook](mra/playbooks/PLAYBOOK_representation-changes.md).

Keep durable engineering knowledge in [MRA](mra/_standard/SPEC_mra.md).
Leave all five files under `mra/_standard/` intact. Upgrade the entire
bundle in a dedicated commit. Keep source, raw data and generated artifacts
outside MRA. Verify local links and filename case in a clean checkout.

Distinguish observed results from guarantees and hypotheses. Give readers
enough information to reproduce a claim without access to another checkout.
Follow [SECURITY.md](SECURITY.md) for confidential reports.
