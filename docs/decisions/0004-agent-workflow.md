# 0004: Claude orchestrates, Antigravity writes, Codex audits, GitHub is the record

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner (approved)

[Decision 0030](0030-milestone-workflow.md) supersedes the role assignments in this decision.

## Context

Several AI agents and the owner work on the same code. Without clear roles and one shared record, work gets duplicated or lost.

## Decision

Claude splits work into GitHub issues and verifies results. Antigravity writes code, one issue per pull request. Codex reviews every pull request and runs the pre-launch audit. The owner signs off milestone gates. GitHub issues and pull requests are the only record of work.

## Consequences

Every change goes through a pull request. Rules for agents live in [AGENTS.md](../../AGENTS.md).
