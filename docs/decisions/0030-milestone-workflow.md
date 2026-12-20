# 0030: Milestone branches, agent review roles and temporary local gate

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Codex

## Context

The project now uses multiple parallel AI agents under the owner's GitHub account while GitHub Actions jobs fail with zero steps because of an account billing block. The earlier workflow ([0004](0004-agent-workflow.md) and [0010](0010-agent-builds-first-release.md)) had a single writer, Claude orchestrating, and Actions gating `main`, which causes merge bottlenecks, role collisions, and blocked merges.

## Decision

1. **Roles:**
   - **Codex (Orchestrator & Independent Auditor):** Splits milestones into issues, assigns disjoint lanes, audits and merges issue PRs into `milestone/M<n>`, writes `docs/audits/`, keeps docs current, and runs the pre-launch audit. Does not write feature code.
   - **Antigravity (`agy`, up to 3 parallel writers):** Each takes one issue in a disjoint lane and worktree (`issue-<n>-<slug>`), writes code and tests, passes the local gate, and opens a draft PR against `milestone/M<n>`. Does not touch files outside its lane, merge PRs, or decide owner items.
   - **`opencode` (Fixer):** Takes `bug` or `fix` issues, writes a failing test first, fixes the bug, passes the local gate, and opens a draft PR against `milestone/M<n>`. Does not add features or alter another agent's open branch.
   - **Claude (Milestone Approver & Publisher):** On owner request, checks out `milestone/M<n>`, reruns the local gate, spot-checks the audit, merges `milestone/M<n>` into `main` via merge commit, and cleans up.
   - **Owner (Gatekeeper):** Retains sole authority over stop-list decisions (M1 sign-off, backup retention, `person_hold` export, `#90` export design, [0023](0023-reset-export-retention.md), accepting ADR 0029 or 0030, product name/trademark, vendor colours, making the repo public or changing `LICENSE`), repo settings, billing, secrets, production deploys, and final release.

2. **Branches, stacked work and merge policy:**
   - `issue-<n>-<slug>` draft PRs target `milestone/M<n>` (or their stacked parent PR in dependency order) and are squash-merged by Codex after audit.
   - One PR per milestone (`milestone/M<n>` → `main`, labelled `needs-claude`, with the milestone evidence block) is merged by Claude using a **merge commit**.
   - Stacked milestones (`milestone/M<n+1>`) branch from the head of `milestone/M<n>` without waiting for Claude. If Claude requests changes on `milestone/M<n>`, fixes land there and `milestone/M<n+1>` is rebased.

3. **Temporary local gate and GitHub protection:**
   - Until GitHub Actions runs again, CI is replaced by the local gate in [AGENTS.md](../../AGENTS.md) (`scripts/check-layout.sh`, `cargo fmt --check`, `cargo build --locked`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, `SQLX_OFFLINE=false cargo test --workspace` against migrated PostgreSQL 16/17, `cargo sqlx prepare --workspace --check -- --all-targets`, and `target/debug/backbone brand check`).
   - Issue PRs include step exit codes and output tails from the head commit; milestone PRs include the full evidence block (head SHA, `BUILD.md` checklist with test/`file:line` proof, gate tails with date, `docs/audits/` link with 0 critical/high findings, doc currency, owner items). Never skip/disable tests or use `--no-verify`.
   - `main` branch protection keeps `0` required approvals while agents share the owner's GitHub account and no required Actions checks while billing blocks jobs. Agents never change repository settings or billing.

## Consequences

- Up to three `agy` writers can build independent plugin lanes in parallel without waiting on `main` merges or blocked GitHub Actions.
- Once accepted by the owner, this supersedes the role assignments in [0004](0004-agent-workflow.md) and the single-writer v1 build rule in [0010](0010-agent-builds-first-release.md); until then, it records the active temporary workflow under [AGENTS.md](../../AGENTS.md) and [REPOSITORY.md](../REPOSITORY.md).
- When Actions billing is restored or agents receive separate GitHub accounts, required status checks and approvals should be re-enabled by the owner.
