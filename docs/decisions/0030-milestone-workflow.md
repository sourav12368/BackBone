# 0030: Milestone branches, agent review roles and temporary local gate

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Codex

## Context

The project now uses multiple parallel AI agents under the owner's GitHub account while GitHub Actions jobs fail with zero steps because of an account billing block. The earlier workflow ([0004](0004-agent-workflow.md) and [0010](0010-agent-builds-first-release.md)) had a single writer, Claude orchestrating, and Actions gating `main`, which causes merge bottlenecks, role collisions, and blocked merges.

## Decision

1. **Roles:**
   - **Codex (Orchestrator & Independent Auditor):** Splits milestones into issues, assigns disjoint lanes, independently reruns the local gate on the reviewed head, audits and merges issue PRs into `milestone/M<n>`, writes `docs/audits/`, keeps docs current, and runs the pre-launch audit. Does not write feature code.
   - **Antigravity (`agy`, up to 3 parallel writers):** Each takes one issue in a disjoint lane and worktree (`issue-<n>-<slug>`), writes code and tests, passes the local gate, and opens a draft PR against `milestone/M<n>`. Does not touch files outside its lane, merge PRs, or decide owner items.
   - **`opencode` (Fixer):** Takes `bug` or `fix` issues, writes a failing test first, fixes the bug, passes the local gate, and opens a draft PR against `milestone/M<n>`. Does not add features or alter another agent's open branch.
   - **Claude (Milestone Approver & Publisher):** On owner request, checks out `milestone/M<n>`, reruns the local gate, spot-checks the audit, merges `milestone/M<n>` into `main` via merge commit, and cleans up merged branches.
   - **Owner (Gatekeeper):** Retains sole authority over stop-list decisions (M1 sign-off, backup retention, `person_hold` export, `#90` export design, [0023](0023-reset-export-retention.md), accepting ADR 0029 or 0030, product name/trademark, vendor colours, making the repo public or changing `LICENSE`), repo settings, billing, secrets, production deploys, and final release.

2. **Branches, stacked work and merge policy:**
   - Every `issue-<n>-<slug>` draft PR targets `milestone/M<n>` before audit and merge (existing stacks are retargeted to `milestone/M<n>` and merged in dependency order) and is squash-merged by Codex after audit.
   - One PR per milestone (`milestone/M<n>` → `main`, labelled `needs-claude`, with the milestone evidence block) is merged by Claude using a **merge commit**.
   - Stacked milestones (`milestone/M<n+1>`) branch from the head of `milestone/M<n>` without waiting for Claude. Never force-push anyone's branch or rewrite history. For published milestones or changes requested on `milestone/M<n>`, carry fixes forward via a reviewed merge PR—never rebase published or shared branches. For conflicts on unpublished issue work, ask the later author to rebase their unpublished work onto a fresh branch and regenerate `Cargo.lock` and `.sqlx/`.

3. **Temporary local gate and GitHub protection:**
   - Until GitHub Actions runs again, CI is replaced by the local gate in [AGENTS.md](../../AGENTS.md) (`scripts/check-layout.sh`, `cargo fmt --check`, `cargo build --locked`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, `SQLX_OFFLINE=false cargo test --workspace` against migrated PostgreSQL 16/17, `cargo sqlx prepare --workspace --check -- --all-targets`, and `target/debug/backbone brand check`).
   - Issue PRs include step exit codes and output tails from the head commit, and Codex independently reruns the local gate on the reviewed head before merge; milestone PRs include the full evidence block (head SHA, `BUILD.md` checklist with test/`file:line` proof, gate tails with date, `docs/audits/` link with 0 critical/high findings, doc currency, owner items). Never skip/disable tests or use `--no-verify`.
   - `main` branch protection keeps `0` required approvals while agents share the owner's GitHub account and no required Actions checks while billing blocks jobs. Agents never change repository settings or billing.

## Consequences

- Up to three `agy` writers can build independent plugin lanes in parallel without waiting on `main` merges or blocked GitHub Actions.
- The temporary roles, branch/merge rules, and local gate in [AGENTS.md](../../AGENTS.md) and [REPOSITORY.md](../REPOSITORY.md) take effect immediately upon merge of the amendment PR; this ADR stays `Proposed` until accepted by the owner, at which point it supersedes the role assignments in [0004](0004-agent-workflow.md) and single-writer rule in [0010](0010-agent-builds-first-release.md).
- When Actions billing is restored or agents receive separate GitHub accounts, required status checks and approvals should be re-enabled by the owner.
