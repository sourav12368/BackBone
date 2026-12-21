# 0036: Duty destination, delegation and occurrence record

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Claude, awaiting owner

## Context

ADR 0033 requires an explicit destination project and delegation before a duty is scheduled, and a unique occurrence key. A duty today has only a title, assignee and cadence (#141), so nothing can be scheduled safely (#142, #259).

## Decision

Add three columns to `my_work_duty`: `project_id` (nullable), `delegated_by` (nullable person) and `revision` (`integer NOT NULL DEFAULT 1`).

Saving a duty never grants authority. Delegation is a separate, explicit choice: the saving screen offers "Let this duty create tasks as me", off by default, and only a person who holds `projects.edit` for the chosen project at that moment can turn it on. Turning it on sets `delegated_by` to that person. Nothing else sets it, and a save by someone else leaves it empty.

`revision` increases by one in the same transaction whenever `project_id`, `assignee_id`, `cadence`, `weekday`, `month_day`, `starts_on` or `ends_on` changes. That same save clears `delegated_by`, so any change to what the duty does must be delegated again. Changing only the title keeps the revision and the delegation. Setting the delegation records the revision it was given for in the same row, so the scheduler can compare them.

A duty is scheduled only when `project_id` and `delegated_by` are both set. Otherwise it stays unscheduled and shows "needs a project" or "needs your go-ahead" to its editors.

Record each occurrence in `my_work_occurrence(duty_id, local_date, duty_revision, task_id, created_at)` with a unique key on `(duty_id, local_date)`. The company is reached through the duty. The row and the task are created in one runner transaction. A retry finds the row and returns the existing task. A row made under an older revision is returned as is: past occurrences are never rewritten.

## Consequences

Saving a duty needs a project picker and the delegation is implicit, so the screen must say who the duty runs as. Existing duties are unscheduled until edited. Test a duty without a project, a changed delegator, a retry, and two workers on one date.
