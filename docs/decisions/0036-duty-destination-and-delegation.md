# 0036: Duty destination, delegation and occurrence record

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Claude, awaiting owner

## Context

ADR 0033 requires an explicit destination project and delegation before a duty is scheduled, and a unique occurrence key. A duty today has only a title, assignee and cadence (#141), so nothing can be scheduled safely (#142, #259).

## Decision

Add three nullable columns to `my_work_duty`: `project_id`, `delegated_by` (a person) and `revision` (starts at 1, increased by every save). A duty is scheduled only when both `project_id` and `delegated_by` are set; otherwise it stays unscheduled and shows "needs a project" to its editors. `delegated_by` is the person who saved the duty and holds `projects.edit` for that project at the time; any later save by another person replaces the delegation, and a save that changes project, assignee or cadence bumps `revision`.

Record each occurrence in `my_work_occurrence(duty_id, local_date, duty_revision, task_id, created_at)` with a unique key on `(duty_id, local_date)`. The company is reached through the duty, so there is no second source of truth. The row and the task are created in one runner transaction. A retry finds the row and returns the existing task. A row whose revision differs from the duty's is returned as is: past occurrences are never rewritten.

## Consequences

Saving a duty needs a project picker and the delegation is implicit, so the screen must say who the duty runs as. Existing duties are unscheduled until edited. Test a duty without a project, a changed delegator, a retry, and two workers on one date.
