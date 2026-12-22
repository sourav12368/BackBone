# 0045: Schedule the finance recurring and overdue runs

- Status: Superseded by 0046
- Date: 2026-12-22
- Decided by: Proposed by Claude

## Context

`finance.recurring_run` and `finance.overdue_mark` are session actions, so they only run when a person triggers them. Decision 0033 allows only two scheduled actions.

## Decision

Withdrawn. Background work shares one mechanism, the system authority proposed in decision 0046, which runs a closed list of named actions with no person logged in. Finance adds `finance.recurring_run_due` and `finance.overdue_mark_due` to that list in its own core change once 0046 is accepted and merged. Until then both runs stay on-screen buttons.

## Consequences

Core gets one background mechanism, not two. Recurring invoices remain drafts that a person issues.
