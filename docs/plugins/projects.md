# Projects plugin

Tables (migration `migrations/projects/0001_projects.sql`):

- `projects_project`: name (unique ignoring case), owner, optional start and end dates (end not before start).
- `projects_member`: one row per person on a project. The owner is always a member.

## `projects.project_save`

- Capability `projects.edit`. The caller's scope decides who may be a member and whose project may be edited: `own` is the caller only, `team` is people who share an active team with the caller, `all` is everyone active.
- A project is created owned by the caller. Editing needs the project's owner to be inside the caller's scope.
- The member list replaces the old one, except the owner who always stays.
- A person who is unknown, inactive or erased is refused as not found; a person outside the caller's scope is denied. Both leave the database unchanged.
- Dates are `YYYY-MM-DD` and must exist.
- Events: `project.created` or `project.updated`. One audit entry per call, from the runner.

## `projects.task_save`

- Table `projects_task` (migrations `0002_tasks.sql` and `0006_task_revision.sql`): project, assignee, title, due date, status (`todo`, `doing`, `done`; the status only changes through the board and completion actions), and server-owned monotonic `revision` (`bigint NOT NULL DEFAULT 1 CHECK (revision >= 1)`).
- Capability `projects.edit`. The caller must be a member of the project or have the project owner inside their scope, and the assignee inside their scope.
- The assignee must be a member of the project, otherwise the input is refused. A task never moves to another project.
- Creates start at `revision = 1`; edits increment `revision` under the task `FOR UPDATE` row lock.
- Events: `task.created` or `task.updated` emitted through the typed `ActionEvent::task_v1` path with only the server-derived `company_id` and `revision` (never titles or personal text), one audit entry per call. Legacy empty task events (`{}`) remain readable.

## `projects.checklist_add` and `projects.checklist_complete`

- Table `projects_checklist_item` (migration `0003_checklist.sql`): title, and who ticked it off and when. An item is open when both are empty.
- Capability `projects.edit`. The caller must be a member of the task's project or have its owner inside their scope. An unknown task or item is not found; anyone else is denied. Neither writes anything.
- Ticking off or putting back an item records the caller and the time, or clears them.
- Event `checklist.changed` with the task as subject; one audit entry per call.

## `projects.comment_add`

- Table `projects_comment` (migration `0004_comments.sql`): task, author (`created_by`), body of 1 to 2000 characters. Line breaks are kept; other control characters are refused.
- Capability `projects.edit`. The caller must be a member of the task's project or have its owner inside their scope; an unknown task is not found and a stranger is denied, with no writes.
- Event `comment.added` with the comment as subject. The text is personal data and appears only in `projects_comment`, never in an event or audit entry.

## `projects.time_log`

- Table `projects_time_log` (migration `0005_time_logs.sql`): task, person, day worked and minutes (1 to 1440).
- Capability `projects.view`, and the caller must be the task's assignee. Nobody logs time for someone else, not even the project owner; this is refused as denied with no writes.
- The day may be today or earlier in the company timezone. A person's logs for one day add up to at most 24 hours; going over is a conflict. Concurrent logs for the same person are serialised.
- Event `time.logged`, one audit entry per call.

## `projects.task_move`

- Moves a task between the board columns `todo`, `doing` and `done` (the task's `status`). Capability `projects.edit`; the caller must be a member of the project or have its owner inside their scope.
- The action returns the column the card is in afterwards, so the board screen can update without a page reload. The board screen at `/app/projects/board` has one column per status and a card per task from `list_tasks`, so it shows at most the 200 earliest-due tasks. Cards move through `screens::act`, which accepts exactly one `task` and one `to` field (`todo`, `doing` or `done`; anything else is invalid) and runs this action as the caller, so scope, company and the project check are decided here and a refusal changes nothing.
- Moving to a different column increments `projects_task.revision` under the task `FOR UPDATE` row lock and emits `task.moved` with the typed version-1 payload (`company_id` and `revision`, never titles). Dropping a card where it already is leaves `revision` unchanged and publishes no event. One audit entry is recorded per call either way.

## `projects::queries::list_tasks`

- A read, so no event or audit entry. Needs `projects.view`; the scope decides which tasks come back (own: projects the caller belongs to; team: also projects owned by, or tasks assigned to, someone on a shared team; all: everything). Filtering happens in SQL, not on the screen.
- Filters: project, assignee, board column, and overdue. Overdue means not done and due before today in the company's timezone.
- Ordered by due date, then creation order, and capped at 200 rows. The task screen at `/app/projects/tasks` narrows it by path: `tasks/overdue`, `tasks/status/{todo|doing|done}`, `tasks/project/{id}`, `tasks/assignee/{id}`; any other path under `tasks/` is invalid (400), never everything.

## `projects::queries::calendar`

- A read for one month (`YYYY-MM`). It returns only the days that have tasks, earliest first, with the same scope rules as `list_tasks`, and `today` as the date in the company's timezone (not the server's or browser's) so the screen can mark it. Up to 2000 tasks per month. A malformed month is refused.
- `TaskFilter` also takes `due_from` and `due_to` (`YYYY-MM-DD`).
- The calendar screen is not part of this change.

## `projects::queries::task_references`

- A pure paged read for legacy task reconciliation (ADR 0031), with no events, no audit entry, and no automatic backfill.
- Requires a live authorised session with `projects.view` and `all` scope (`own` and `team` scopes and `role_deny` overrides are denied). Re-checks plugin state, scope, active company binding, and cursor visibility on every page.
- Keyset pagination ordered by `projects_task.id ASC` with exclusive cursor `after` and bounded `limit` (`1..=200`, defaulting to `100`).
- Includes completed (`done`) tasks and returns only `id`, `company_id`, `revision`, `assignee`, `due_on`, and `status`, never titles or names.

## `projects::queries::visible_task_references`

- A pure bounded read for personal and team task projections (ADR 0031), with no events and no audit entry.
- Requires a live authorised session with `projects.view` (`own`, `team`, or `all` scope; `role_deny` overrides and inactive or erased callers are denied). Re-checks plugin state, active company binding, and visibility in SQL using `list_tasks` semantics.
- Takes `task_ids` (`0..=200` non-nil UUIDs; exceeding `200` or passing a nil UUID is refused as invalid).
- Silently omits tasks that are missing, belong to another company, or fall outside the caller's current scope (no hidden ID oracle). Returns only `id`, `company_id`, `revision`, `assignee`, `due_on`, and `status` (including `done` tasks), ordered by `projects_task.id ASC`, never titles or names.

## `projects::queries::leased_task_reference`

- A pure read-only consumer lookup for resolving a current task from a verified Projects event lease (ADRs 0031 and 0032), with no events and no audit entry.
- Authorizes the caller-supplied `ConsumerLease` in the same transaction via `core::actions::deliveries::authorize_consumer_read` for reader plugin `projects` and accepts only the registered `my_work` subscriber with event kinds `task.created`, `task.updated`, and `task.moved`.
- Never accepts a caller-supplied task ID or company ID; derives `id` and `company_id` solely from the verified stored event subject and company.
- Returns `Ok(Some(TaskReference))` (including `done` tasks, or `Ok(None)` when the task no longer exists in that company) with only `id`, `company_id`, `revision`, `assignee`, `due_on`, and `status`, never titles or names. While `my_work` has no activated `listens` entries in `plugin.toml`, `authorize_consumer_read` rejects `my_work` task deliveries as `ActionError::Denied`.

## `projects::attachments` (`authorize_task_upload`, `authorize_task_download`, `authorize_task_unlink`)

- Pure read-only authorization checks (no file storage, routes, metadata, events, or audit entries) executed inside the caller's transaction before upload byte intake/publish, download, and unlink (ADR 0034).
- Requires a live authorised session, active non-erased caller bound to a live company, enabled `projects` plugin (`ActionError::PluginDisabled` when missing or disabled), and capability (`projects.view` for download, `projects.edit` for upload and unlink; `role_deny` overrides are denied).
- Always requires current `projects_member` membership on the task's project for every operation even when the caller holds `team` or `all` scope. Locks the company-scoped task and project rows `FOR SHARE` (serializing against `projects.project_save` membership edits) before checking `projects_member` in a subsequent statement so membership revocation cannot race publication.
- Returns `ActionError::NotFound` uniformly for absent, cross-company, and inaccessible tasks (including non-members under `team` or `all` scope and after membership revocation), and `ActionError::Invalid` for nil task IDs.

## Calls for other plugins (decision 0041)

`projects.destination_check(project, person)` and `projects.task_create_scheduled(key, project, assignee, title, due_on)` are registered in core and callable only by My Work. Both run in the caller's transaction as the caller, check the caller's current `projects.edit` grant and company, and need an active member of the project whom that grant covers. The second creates the task whose id is `key` with a `task.created` event; the same key with the same destination returns the same task and writes nothing, a key that disagrees is a conflict.

## Task attachments (decisions 0034 and 0038, #136)

Table `projects_attachment` (migration `0007_task_attachment.sql`): the link from a task to a core `file_object`, with the display name (1 to 120 characters, no path separators or control characters). Unlinking sets `unlinked_at` and `unlinked_by`; rows are never deleted by the app, and the file stays, because removing bytes is a retention decision.

- `projects.attachment_reserve` (`projects.edit`): input task, name, size. The caller must be a current member of the task's project, whatever their scope. Reserves quota in core (`core::files::reserve`, company row locked) and links the file. Event `attachment.reserved`. Refusals write nothing: bad name or size is invalid, a missing task, another company's task or a project the caller is not in is not found, an exhausted quota is a conflict.
- `projects.attachment_download` (`projects.view`): decides that the caller may read this attachment now. Only a linked, not unlinked attachment whose file is `ready` passes; everything else is not found, the same answer as an unknown id. Returns the file id, name and size, never a path. Event `attachment.downloaded`.
- `projects.attachment_unlink` (`projects.edit`): an unlinked or unknown attachment is not found. Event `attachment.unlinked`.
- File names are personal data and never reach an event or audit entry.
- `projects.attachment_stage` (`projects.edit`): input attachment and the staging key. Core re-checks the staged file (owner-only regular file, one link, signature, size equal to the reservation), picks a fresh object key and quarantines it. Returns the object key. A key nothing was staged under or a size that differs from the reservation is invalid; staging twice is a conflict.
- `projects.attachment_publish` (`projects.edit`): only for a quarantined file whose bytes are really at the recorded object key with the reserved size. Marks it `ready`. Repeating it does nothing.
- `projects.attachment_abandon` (`projects.edit`): fails a file that is not `ready`, releasing its quota, and takes the attachment off the task. A ready file is a conflict.

### Receiving and serving the bytes (web)

- `POST /app/projects/upload` (multipart: `task`, `back`, then one `file`): same-origin and session checked, body capped at 10 MiB plus framing, streamed into private staging with the signature check (PDF, PNG, JPEG only). The projects hook then reserves (the real size), stages, runs the scan, moves the bytes only on a clean answer and publishes. Infected, unavailable scanner, or any failure abandons the attachment. Staged bytes are always discarded afterwards.
- `GET /app/projects/download/{attachment}`: runs `projects.attachment_download`, then streams the object with `Content-Disposition: attachment; filename="attachment.<ext>"; filename*=UTF-8''<percent-encoded name>` (RFC 5987, every byte outside letters, digits, `.`, `-`, `_` encoded), `X-Content-Type-Options: nosniff`, `Cache-Control: private, no-store` and a `sandbox` CSP. The volume is never served directly.
- `/app/projects/task/{id}` shows a task with its readable files and an upload form. Everyone who can see the task sees the form; the server refuses people without `projects.edit`.
- Settings: `FILES_DIR` (holds `staging/` and `objects/`, created owner-only; uploads are off when unset) and `SCAN_SOCKET` (clamd unix socket; with it unset every upload fails closed). A sweep every ten minutes fails reservations that never received bytes for an hour so their quota returns (`core::files::expire_all_reserved`).

## Forms and the task page (#137)

Screens under `/app/projects`: `projects` lists the projects the caller works on with "Add a task", "Change this project" and "Start a project"; `project/new` and `project/<id>` hold the project form (name, first and last day, who else works on it); `task/new/<project>` and `task/<id>/edit` hold the task form (title, assignee from the project's people, due day). The task page `task/<id>` shows the details, the checklist (tick off or put back, add a step), comments (add one), time worked (log minutes for a day) and files.

Every write posts to `POST /app/projects/do/<action>` and runs the existing action as the caller: `project_save`, `task_save`, `checklist_add`, `checklist_complete`, `comment_add`, `time_log`, `task_move`. Forms are parsed strictly in `screens::act`: unknown or repeated fields, bad ids, dates or numbers are invalid and nothing is written. Reads are `queries::project_detail`, `project_people`, `company_people`, `my_projects` and `task_detail`; each binds to the caller's company and, where it names a project or task, requires the caller to be part of that project (anything else is not found). Names of colleagues shown in pickers and on comments are the people of the caller's own company, visible to anyone who holds `projects.edit`.
