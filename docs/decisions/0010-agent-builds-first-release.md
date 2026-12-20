# 0010: One coding agent builds v1 end to end, audit afterwards

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner

[Decision 0030](0030-milestone-workflow.md) supersedes the single-writer rule in this decision.

## Context

The owner wants the whole of v1 written by one coding agent (Codex, or Gemini) using its own token budget, and the result audited afterwards, rather than issue-by-issue work through the design gate.

## Decision

The coding agent follows [BUILD.md](../BUILD.md) and [CODING.md](../CODING.md) milestone by milestone, opening pull requests as it goes. When the build is done, Claude audits it and lists fixes. The design gate in the roadmap is replaced by the milestone definitions of done. This changes how [0004](0004-agent-workflow.md) is applied for v1; the roles return to 0004 after the audit.

## Consequences

BUILD.md and CODING.md must be complete enough to build from. Every milestone's definition of done is the check the audit starts from.
