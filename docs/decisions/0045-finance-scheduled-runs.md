# 0045: Schedule the finance recurring and overdue runs

- Status: Proposed
- Date: 2026-12-22
- Decided by: Proposed by Claude

## Context

`finance.recurring_run` makes the draft invoices that are due, and `finance.overdue_mark` announces newly overdue invoices. Both are session actions, so today a person presses a button or an API caller runs them. Decision 0033 allows only two actions to run on a schedule (`my_work.duty_occurrence` and `projects.task_create_scheduled`), and a scheduled run needs a stored delegation from a person (decision 0037) that today names a project and an assignee. Neither fits finance as it stands. Opening this up is a core change and a change to what runs without a person present, so it is the owner's choice.

## Decision

Proposed: add `finance.recurring_run` and `finance.overdue_mark` to the scheduled actions, delegated by the person who owns the template or invoice, with a delegation shape that does not need a project or assignee. Until the owner accepts this, neither runs on a timer. The finance screens will offer both as buttons for a person with `finance.edit`.

Only the email delivery job runs on a timer now. It needs no authority beyond sending rows an action already queued.

## Consequences

- Without acceptance, recurring invoices appear only when someone runs the generator, and overdue notices only when someone runs the check.
- With acceptance, a small core change (lane:core, its own PR) extends decision 0033's list and the delegation table, with tests that a revoked or changed delegation stops the run.
- Generated invoices stay drafts either way. Issuing remains a human action.
