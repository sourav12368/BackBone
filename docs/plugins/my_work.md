# My Work plugin

Table `my_work_duty` (migration `migrations/my_work/0001_duties.sql`): a recurring duty with a title, an assignee, a cadence (`daily`, `weekly` on a weekday 1 to 7 where 1 is Monday, or `monthly` on a day 1 to 31), a start date and an optional end date. A month shorter than the chosen day runs on its last day. The database rejects a cadence whose day columns disagree.

## `my_work.duty_save`

- Capability `my_work.duties`. The assignee, and for an edit the current assignee, must be inside the caller's scope: `own` is the caller only, `team` is people who share an active team, `all` is every active person.
- An unknown duty, or an assignee who is unknown, inactive or erased, is refused as not found; one outside the scope is denied. Both leave the database unchanged.
- Event `duty.changed`, with one audit entry from the runner.
- Optional `project` is where the duty's tasks will go (migration `0003_duty_destination.sql`, decision 0036). Saving it alone grants nothing and a duty with no project is never scheduled. `go_ahead: true` (needs a project) first runs the core call `projects.destination_check` as the person saving, so the project must be in their company, they must hold `projects.edit` on it and the assignee must be an active member they cover; only then is a go-ahead recorded for the new revision (`core::scheduler::delegate`). A refusal saves nothing.
- `revision` starts at 1 and rises by one in the same transaction whenever the assignee, cadence, weekday, month day, start date, end date or project changes. That save also withdraws any live go-ahead the duty holds (`core::scheduler::revoke`), so a changed duty must be agreed again. A new title alone keeps both.
- Table `my_work_occurrence(duty_id, local_date, duty_revision, task_id, created_at)` with primary key `(duty_id, local_date)` is the once-per-date record; the app role can read and insert it, never change or delete it. 

## `my_work.duty_occurrence`

Scheduled authority (decision 0037): runs as the person who gave the go-ahead, only with a go-ahead that is live and matches the duty's current revision, project and assignee, and only for a due date that has arrived. It inserts the `my_work_occurrence` row first (`ON CONFLICT DO NOTHING`), then calls `projects.task_create_scheduled` with the new task id as the key (decision 0041). A second run of the same date, or a second worker, finds the row and creates nothing. The task call re-checks the delegator's live `projects.edit`, the project's company and the assignee's membership, so a lost grant, a removed member or a switched-off plugin on either side refuses the run and writes nothing. The call's `task.created` event and the one audit entry belong to this action.

`scheduled::run_due(pool)` runs every scheduled duty's due dates, at most 50 per duty per pass, starting at the day the go-ahead was given (never earlier, so a duty with an old start date does not flood a project). The app calls it once a minute (`plugins::start_scheduler`). A refusal for one duty is counted and does not stop the others.

## Occurrence dates

- `occurrences::DutySchedule` and `occurrences::LocalDate` enumerate company-local `YYYY-MM-DD` dates inside the inclusive `[starts_on, min(through, ends_on)]` window using `Cadence::validate` and `backbone_core::dates::parse`.
- `monthly` days greater than a month's length clamp to that month's last day (including 29 February in leap years and 28 February in non-leap and non-400 century years).
- `DutySchedule::occurrences(after, through, limit)` returns up to `limit` dates (`1..=MAX_BATCH`) strictly after `after`, along with `next_after` and `has_more`, so catch-up resumes without duplicates or gaps. Worker authority, occurrence persistence and task creation stay in #142.

## Task projection (`my_work_task_projection`)

- Table `my_work_task_projection` (migration `migrations/my_work/0002_task_projection.sql`): expand-only projection storage for ADR 0031, keyed by `(company_id, task_id)` with positive `revision` (`>= 1`) and non-nil `task_id`.
- Each row represents either an active assignment (`removed_at IS NULL`, non-null `assignee_id`, optional `due_on`) or a removal marker (`removed_at IS NOT NULL`, `assignee_id IS NULL`, `due_on IS NULL`) so completed or deleted tasks retain their removal revision with no obsolete personal data.
- Stores reference columns only: no task titles and no foreign keys or direct access to `projects_*` tables.
- Least-privilege `app` grants in `deploy/init-app.sh` allow `SELECT` on `(company_id, task_id, revision, assignee_id, due_on, removed_at)`, `INSERT` on `(id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)`, and `UPDATE` on `(revision, assignee_id, due_on, removed_at, updated_at)`, with no `DELETE` or `TRUNCATE`. Production writes wait for the receipt action.

## `my_work::queries::personal_candidates`

- Internal bounded candidate read over `my_work_task_projection` (ADR 0031), with no events, no audit entry, and no direct HTTP or screen exposure.
- Requires a live authorised session with `my_work.view` (`role_deny` overrides, expired sessions, and inactive or erased callers are denied; a disabled `my_work` plugin returns `PluginDisabled`). Re-checks plugin state, session, company binding, and `assignee_id = caller` on every page.
- Derives company-local `DateWindows` via `Access::company_dates` inside the same authorised transaction using the company's timezone and ISO `week_start` (`1..=7`), ignoring any client-supplied time or company, and returns it on `PersonalCandidatePage.windows`.
- Omits removal markers (`removed_at IS NULL`), orders deterministically by `(due_on ASC NULLS LAST, task_id ASC)` with an opaque keyset cursor (`after`) and bounded `limit` (`1..=200`, defaulting to `100`), applies any cursor without a hidden ID oracle, and returns only `task_id` and `revision` for the app to pass to `projects::queries::visible_task_references`.

## `my_work::queries::group_due_windows`

- Groups already visibility-checked `DueKey<T>` items into `DueWindowGroups` (`overdue`, `today`, `this_week`, `this_month`) using server-derived `DateWindows` (`PersonalCandidatePage::group_due_windows`, `TeamCandidatePage::group_due_windows`, or `group_due_windows`), sorting each bucket deterministically via `DateWindows::compare` and omitting `Later`, `NoDate`, and `Completed` items.
- Operates strictly on visibility-checked inputs supplied by the app layer; never reads or exposes raw `my_work_task_projection` due dates directly and never activates screens.

## `my_work::queries::team_candidates`

- Internal bounded candidate read over `my_work_task_projection` (ADR 0031), with no events, no audit entry, no direct queries against `team` or `projects_*` tables, and no direct HTTP or screen exposure.
- Requires a live authorised session with `my_work.team` (`team` or `all` scope; `own` scope, `role_deny` overrides on `my_work.team` or `my_work.view`, expired sessions, and inactive or erased callers are denied; a disabled `my_work` plugin returns `PluginDisabled`).
- Verifies projected assignees via `Access::managed_staff` inside the same authorised transaction so only active, non-erased, same-company members of active teams managed by the caller are returned (no peers, no self, no archived teams, no `all`-scope bypass), and derives company-local `DateWindows` via `Access::company_dates` (`TeamCandidatePage.windows`).
- Omits removal markers (`removed_at IS NULL`), orders deterministically by `(due_on ASC NULLS LAST, task_id ASC)` with an opaque redacted keyset cursor (`TeamCandidateCursor` with private fields, no `Serialize`, and redacted `Debug`) that progresses across filtered/hidden pages without exposing hidden data or an ID oracle, and returns only `task_id` and `revision` for the app to pass to `projects::queries::visible_task_references`.

## `my_work.task_reconcile`

- Server-only action (`ReconcileTask` in `actions::reconcile`) applying one trusted server-derived `TaskSnapshot` (from `crates/app/src/my_work.rs`) to `my_work_task_projection` through `core::actions::run`. Arbitrary snapshot deserialization is rejected (`ReconcileInput::deserialize` fails closed), and no HTTP, API, automation, or event-listener paths are enabled.
- Requires live `all`-scope `my_work.view` and `projects.view` (verified for the exact initiating session via `Access::verify_projects_view_all`), both `my_work` and `projects` plugins enabled, matching verified company, positive revision, and a valid in-company assignee (active and non-erased for open tasks).
- Resolves concurrent first writes and edits atomically under row/conflict locks using `decide_reconciliation` and `WHERE my_work_task_projection.revision < EXCLUDED.revision`, clears `assignee_id` and `due_on` on completion, refuses stale and duplicate revisions with `ActionError::Conflict` and zero writes, and records one reference-only `task.reconciled` (`TaskReferenceV1`) event and one audit entry per change.

## `my_work.task_consume`

- Server-only event consumer action (`ConsumeTask` in `actions::consume`) running under `AuthorityKind::EventConsumer` (`core::actions::run_consumer`) with fail-closed deserialization (`ConsumeTaskInput::deserialize`) and no manifest subscription (`listens` remains empty until activation).
- Verifies an active `my_work` delivery lease, matching company, enabled `my_work` plugin switch, stored task subject, declared Projects source kind (`task.created`, `task.updated`, `task.moved`; refusing `task.reconciled` and non-task kinds), and company-bound `EventPayload` (`TaskReferenceV1` or legacy `{}`), and binds them to server-derived `CurrentTaskState` (`Present(TaskSnapshot)` or `Deleted`).
- Reuses `my_work_task_projection` monotonic persistence (`decide_invalidation` for v1 payloads, `decide_reconciliation` for legacy empty payloads) and records the durable `event_receipt` in the same transaction as the projection write, `task.reconciled` event, and reference-only system audit entry; clears `assignee_id` and `due_on` on completion or deletion.
- Duplicate deliveries return the prior `event_receipt` outcome (`duplicate = true`) without touching the projection or emitting events; stale/superseded deliveries record a `Stale` receipt without overwriting a newer revision or emitting `task.reconciled`; snapshots older than the event revision (`snap.revision < ev_rev`) are refused with `ActionError::Conflict` and zero writes.
- End-to-end `core::actions::run_consumer` success execution and automatic fan-out wait on manifest activation (`plugin.toml` `listens`) and worker handler registration; while `listens` is empty, `run_consumer` fails closed at `verify_registered_subscription` with `ActionError::Denied`.

## Live from task events, and the screens (#143, #145, #146)

- `plugin.toml` now lists `task.created`, `task.updated` and `task.moved` under `listens`. The app starts the worker with one handler for each (`plugins::event_registry`): it resolves the leased task through `leased_task_snapshot` and runs `my_work.task_consume`, which updates the projection and records the receipt in one transaction. Completing a task on the board removes it from the projection, so it leaves both views.
- `/app/my_work` groups the caller's open tasks as Overdue, Today, This week and This month, with overdue first and the oldest first inside a group, in the company's timezone and week start. `/app/my_work/team` shows the same groups for the people the caller manages (`my_work.team`); a person who does not manage anyone is refused.
- Titles and names are read live for the tasks and people the caller may already see, never stored in the projection. A task whose title the caller cannot read shows an empty title rather than disappearing. Each group shows at most one page of 100 candidates; paging controls are not built yet.
- Tested end to end through the real events, worker handler and screens: a task overdue by one day shows first for its assignee and to the manager, stays out of a peer's views, and goes when moved to done.

## Lead follow-ups (M4, #158)

- `/app/my_work` ends with a "Lead follow-ups" table: open leads the caller owns whose follow-up is overdue or due in the next seven days, overdue first. It is read live through `leads::followups::due`, so a new lead (a Meta test lead included) is there as soon as it is filed, far inside the one-minute promise, and a lead that is handed to someone else (`leads.lead_reassign`) leaves the old owner's list and joins the new owner's on the next view.
- Why live and not a projection: the list is small, scoped to one person, and a projection would add a second copy that could lag. The section is left out for someone who cannot see Leads or when Leads is switched off.
- Tested end to end: a signed Meta lead is filed, shows for its owner only, and follows a reassignment.
### Duties screens and the go-ahead (#142)

`/app/my_work/duties` lists the duties inside the caller's `my_work.duties` scope, with the day the current go-ahead was given (or "Not creating tasks"), a way to change each, and "Stop creating tasks" where a go-ahead stands. `/app/my_work/duties/new` and `/duties/<id>` show the form: title, how often (and the weekday or month day that cadence uses), first and last day, the project for its tasks (only projects the person works on) and a checkbox "Create its tasks automatically" that says plainly that tasks are created as that person, while signed out, and that changing the duty stops it until ticked again.

Posts go to `POST /app/my_work/do/duty_save` and `duty_withdraw`. The form is parsed strictly (unknown or repeated fields are invalid; only the day field the chosen cadence uses is read; `go_ahead` is absent or `on`). Saving runs `my_work.duty_save`, which checks the destination with Projects as the person and refuses the whole save when it fails. `my_work.duty_withdraw` (`my_work.duties`, same reach over the assignee as saving) revokes the live go-ahead and returns whether there was one; the duty and its past tasks stay. Core gained a general `Block::Form` (fields: text, date, choice, check, hidden) and `current_person(ctx)`.

### Paging the My Work screens (#146)

`/app/my_work` and `/app/my_work/team` show one window of candidates (100) split into Overdue, Today, This week and This month. Later windows are at `/app/my_work/page/<n>` and `/app/my_work/team/page/<n>`; the screen links "Earlier tasks" and "Later tasks" only when such a page exists. The candidate cursors are opaque, so page `n` is reached by walking `n` windows from the start; `n` is limited to 50. Page numbers must be canonical (`1`, not `01` or `0`) or the path is invalid, and a page past the end is not found rather than empty.
