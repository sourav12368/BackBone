# 0040: Claude audits and integrates issue PRs

- Status: Proposed
- Date: 2026-12-22
- Decided by: Owner asked for it in the project chat; recorded by Claude

## Context

Decision [0030](0030-milestone-workflow.md) made Codex the auditor and the merger of issue PRs into `milestone/M<n>`. On 2026-12-22 Codex declined the security-focused audits and fixes, which stopped the merge loop. The owner asked Claude to take over audits, security fixes and merges into the M2 and M3 branches.

## Decision

Claude audits issue PRs, reruns the local gate on the reviewed head, and squash-merges them into `milestone/M<n>`. Codex keeps writing issues and assigning lanes to `agy` writers and `opencode`. Claude does not audit PRs it wrote itself: such a PR waits for the owner or another auditor. Merges into `main` still happen only when the owner asks, with a merge commit, and the owner's stop-list stays untouched.

## Consequences

Roles in [AGENTS.md](../../AGENTS.md) and [REPOSITORY.md](../REPOSITORY.md) change as described. One agent now audits and merges, so the local gate rerun and the audit notes on each PR are the evidence. This record supersedes the auditor role in 0030 once the owner accepts it.
