# 0041: Cross-plugin calls through a core registry

- Status: Accepted
- Date: 2026-12-22
- Decided by: Owner

## Context

Plugin crates depend only on core. Decisions 0033 and 0036 need My Work to create a Projects task once per duty occurrence, in one transaction, as the person who delegated the duty, and to check at save time that the destination project exists and that the delegator may edit it. Those facts live in Projects tables. My Work may not read them, depend on the Projects crate, or add foreign keys to them. An event and consumer would work but takes two transactions and a receipt to make "once" true, and the person would see a task appear a moment after the duty ran.

## Decision

Core owns a closed registry of named calls, next to the screen registry of decision 0039. A plugin registers a function under a name `<plugin>.<call>` at start-up. A call takes and returns JSON, so core never learns a plugin's types. The registry is a list written into core, in the same way as the scheduled actions of decision 0037: a name that is not on the list cannot be registered or invoked. Two calls exist at first:

- `projects.destination_check(project, person)` returns whether the project exists in the caller's company and whether `person` is a member who currently holds `projects.edit` for it. My Work calls it from duty save, before it records a delegation, and from the scheduled run.
- `projects.task_create_scheduled(key, project, assignee, title, due_on)` creates one task and returns its id.

A call runs inside the caller's transaction, under the caller's own `Access`. It never runs as a new actor and never opens a session. The call:

- is refused with `PluginDisabled` unless both the calling and the called plugin are switched on, checked when it runs;
- resolves the grant and scope it needs from the current grants of `access.actor` (a new core helper `Access::scope_for(capability)`), never from anything the caller passes in, so a delegator who lost `projects.edit` fails the call and nothing is written;
- binds every query to the actor's company, so another company's project is `NotFound`;
- returns the events it wants written, which the runner appends to the calling action's events. The calling action writes the one audit entry.

Exactly once: `my_work_occurrence` has a unique key on `(duty_id, local_date)` (decision 0036). The scheduled action inserts that row first with `ON CONFLICT DO NOTHING`. If the row exists it returns the existing task and calls nothing. Otherwise it calls `projects.task_create_scheduled` with the key, stores the returned task id on the row, and commits both in the one transaction. The Projects call refuses a key whose stored task disagrees with the project, assignee or title it is given.

## Consequences

Cross-plugin behaviour is visible in one list in core, can be audited by reading it, and each call has its own refusal tests. Adding a call is a core change with an ADR. Plugins stay independent: a plugin that is not installed or is switched off makes its calls fail closed. The registry holds function pointers only, not data. Test each call with a foreign company, a lost grant, a switched-off plugin on either side, a retry, and two workers on one date.
