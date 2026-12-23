# Function map

Every action Backbone offers, by plugin. This is the contract agents build against and auditors check. Status: **planned** (design phase). Update this file in the same PR that adds or changes an action.

Format: `plugin.action` — who can call it (capability, scope) — what it does — events published.

## core

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `core.install` | Private install terminal, empty company table | Creates the first owner with Argon2id and verified TOTP in one transaction | `company.installed` |
| `core.sign_in` | public | POST `/sign-in` verifies the password and unused TOTP code for an enrolled owner and issues an eight-hour session | `session.started` |
| `core.sign_out` | self | POST `/sign-out` revokes the current session and expires its cookie | `session.ended` |
| `core.reset_request` | public, system audit | Queue a single-use email code for an active enrolled account | `password.requested` |
| `core.reset_claim` | worker | Lease delivery or remove an expired request | `reset.claimed`, `reset.expired` |
| `core.reset_delivery` | worker with current lease | Acknowledge delivery or schedule retry | `reset.delivered`, `reset.failed` |
| `core.reset_cleanup` | worker system action | Delete one expired or inactive-person request; each deletion is separately audited | `reset.cleaned` |
| `core.outbox_claim` | worker | Lease the next due outgoing message for ten minutes, or fail one whose recipient is inactive, erased or has no address | `outbox.claimed`, `outbox.failed` |
| `core.outbox_finish` | worker with current lease | Mark a message sent, or schedule a retry (1 then 5 minutes), or fail it after three attempts; keeps only an error code | `outbox.sent`, `outbox.retry`, `outbox.failed` |
| `core.outbox_cleanup` | worker system action | Delete one sent message older than 30 days or failed one older than 90; each deletion is separately audited | `outbox.cleaned` |

`core::actions::outbox::queue` is not an action. A plugin action calls it inside its own transaction to queue a message for an active person of the same company ([decision 0045](decisions/0045-approval-link-delivery.md)). The closed templates are `ApprovalLink` and `Rendered { subject, body }`, text the plugin already wrote: the subject is one line with no control characters (at most 150 bytes), the body allows CRLF or LF and no other control character (at most 850 bytes), so subject, one newline and body stay inside the 1024-byte field seal. `queue_system` is the same for a system action, which has no person: it takes the company from the caller's own rows and refuses any actor but the system. `outbox::status(pool, company, id)` lets a plugin read whether a message of its company is still pending, sent or failed (or gone after clean-up); it reads the state only.
| `core.password_reset` | email code and fresh TOTP | Change the password and revoke all sessions | `password.changed` |
| `core.person_export` | active person's session | Download the person's current core data as JSON and CSV in a ZIP; include only self-owned reset timestamps and allowlisted status history, never reset secrets or worker state | audit only |
| `core.person_export_admin` | `admin.people` (All) | Download another person's core data as the same JSON and CSV ZIP, including a person whose account is inactive; refuses an anonymised person and leaves the audit row free of personal values. The export-row cap and background job are handled in the export-limit work | `person.exported` |
| `core.consent_record` | self | Record the caller's consent for a purpose with the version of the notice shown; the server records how it was captured (`web_self_service`), and a duplicate active consent is a conflict | `consent.given` |
| `core.consent_withdraw` | self | Withdraw the caller's active consent for a purpose; a purpose with no active consent is not found | `consent.withdrawn` |
| `core.consent_list` | self session | List the caller's own consent records with purpose, capture method, notice version and dates | read only |
| `core.regional_save` | `admin.settings` (All) | Updates company locale, time zone, currency and week start | `settings.changed` |
| `core.person_invite` | `admin.people` (All) | Implemented in core and `/admin/people/invite`. Creates a person in the caller's company with status `invited` from a name and email (duplicate email any case is a conflict) and queues a single-use `staff_invitation` email with an empty marker payload and provisional 24-hour expiry | `person.invited` |
| `core.invitation_resend` | `admin.people` (All) | Implemented in core and `/admin/people/{id}/resend`. Replaces an invited person's pending invitation (including legacy invited rows), immediately invalidating any previous code or setup challenge. No automatic role grants | `invitation.resent` |
| `core.invitation_start` | Public (single-use email code) | `POST /accept-invite` proves mailbox access by exchanging the single-use email code (stored as SHA-256 digest only) for an independent short-lived setup challenge and freshly generated encrypted authenticator seed bound to the invited person | `invitation.setup_started` |
| `core.invitation_accept` | Public (setup challenge + fresh TOTP + password) | `POST /accept-invite/complete` verifies the setup challenge, a fresh six-digit TOTP code and a 15–256 character password, inserts credential and TOTP with consumed step, activates the person once, retires the challenge and creates no session until normal sign-in | `person.activated` |
| `core.invitation_cleanup` | worker system action | Delete one expired or closed pending invitation and close its queued delivery | `invitation.cleaned` |
| `core.people_list` (read) | `admin.people` (All) | Lists everyone in the caller's company not yet erased, with status, owner/legal-hold flags and role names; no audit row, like other list reads | (none) |
| `core.person_deactivate` | `admin.people` (All) | Implemented in core and `/admin/people/{id}/deactivate` (with explicit confirmation). Deactivates another person in the same company (protecting self and the last active owner), deletes pending password resets, ends all sessions and keeps history | `person.deactivated` |
| `core.person_erase` | `admin.people` (All) | Implemented in core and `/admin/people/{id}/erase` (rate-limited). Anonymises another non-owner in the actor's own company while the actor is active, after a second confirmation (current email), a fresh single-use authenticator code from the caller and a recorded reason; other companies' people, erased people and owners are refused without writing, events, audit or disclosing holds or retention; refused while a legal hold or a legal-obligation retention rule applies; removes credentials/access, detaches consent, records Article 19 notifications and leaves event history untouched | `person.erased` |
| `core.person_hold_set` | `admin.people` (All) | Sets or releases a legal hold for another non-erased person in the actor's own company with a required reason, as an append-only record; other companies' people and erased people are refused without writing; blocks erasure while held | `person.hold_changed` |
| `core.retention_save` | `admin.settings` (All) | At `/admin/gdpr/retention`, creates or updates one retention period for a type in the closed set, requires a justification and appends a revision; saving never deletes | `retention.changed` |
| `finance.retention_purge` | `finance.edit` (All) | Preview a company count and cut-off without writing. Confirm the current count and a reason to remove expired records or redact addresses under an in-force rule. | `finance.retention_purged` |
| `payroll.retention_purge` | `admin.settings` (All) | Preview without writing. Confirm the current count and a reason to remove expired locked runs or export history under an in-force rule. | `payroll.retention_purged` |
| `core.retention_list` | `admin.settings` (All) | Lists configured retention periods with the `in_force` switch (surfaced read-only at `GET /admin/gdpr/retention` and summarised at `GET /admin/gdpr`) | read only |
| `core.retention_history` | `admin.settings` (All) | Lists the append-only change history for one data type, newest first | read only |
| `core.processing_activity_save` | `admin.settings` (All) | Creates or updates the company's GDPR processing register | `processing.activity_changed` |
| `core.processing_activity_list` | `admin.settings` (All) | Lists the company's processing activities | read only |
| `core.processing_activity_history` | `admin.settings` (All) | Lists append-only snapshots for one processing activity | read only |
| `core.processing_activity_export` | `admin.settings` (All) | Exports the company processing register as CSV (at most 5,000 activities, otherwise `action.too_large`) and audits the download | read only |

The company processing register can be downloaded by an All-scope `admin.settings` user at `GET /gdpr/processing-register.csv`. `GET /admin/gdpr` surfaces only the privacy tools each administrator is allowed to use (`admin.settings` All for processing CSV, breach CSV and PDF within the 5,000-row limit, impact assessment CSV and read-only retention rules; `admin.people` All for erasure in `/admin/people`; self-session `/gdpr/consent` for consent records).

| Action | Needs | Does | Emits |
| --- | --- | --- | --- |
| `core.breach_record` | `admin.settings` (All) | Records a personal-data breach: awareness time, nature, categories and aggregate counts, role, notification decisions and follow-ups. Refuses individual identifiers | `breach.recorded` |
| `core.breach_revise` | `admin.settings` (All) | Updates a breach record and appends a revision. The original awareness time stays; changing it also emits `breach.awareness_corrected` | `breach.revised` |
| `core.breach_list` / `core.breach_history` | `admin.settings` (All) | Lists the company's incidents (with the 72-hour review time and late-entry flag) or one incident's revisions | read only |
| `core.breach_export` | `admin.settings` (All) | Exports the breach register as CSV or PDF (at most 5,000 incidents, otherwise `action.too_large`; PDFs render locally in memory with embedded fonts, bounded pages/bytes and no markup parser) and audits the download | read only |

The breach register can be downloaded by an All-scope `admin.settings` user at `GET /gdpr/breach-register.csv` and `GET /gdpr/breach-register.pdf`. Recording a breach never sends a notification; it only records whether the company decided to notify.

| Action | Needs | Does | Emits |
| --- | --- | --- | --- |
| `core.dpia_record` | `admin.settings` (All) | Records a DPIA screening linked to a processing activity: triggers considered and present, outcome, and the assessment, decision and approval when a DPIA is required. Refuses individual identifiers | `dpia.recorded` |
| `core.dpia_revise` | `admin.settings` (All) | Updates a DPIA record and appends a revision. Approval is stamped only when `approve` is set; otherwise any earlier approval is cleared | `dpia.revised` |
| `core.dpia_list` / `core.dpia_history` | `admin.settings` (All) | Lists the company's DPIA records or one record's revisions | read only |
| `core.dpia_export` | `admin.settings` (All) | Exports the DPIA register as CSV (at most 5,000 records, otherwise `action.too_large`) and audits the download | read only |

The DPIA register can be downloaded at `GET /gdpr/dpia-register.csv` with the same access rules. A decision to proceed needs the full assessment and cannot be taken while residual risk is high.
| `core.role_save` | `admin.roles` (All) | Implemented in core and `/admin/roles/save`. Creates or edits a role card in the actor's company and replaces its non-restricted grid cells. Each cell is `off` (a refusal), `own`, `team` or `all`; a capability left out is unset. Capabilities must exist in the core list or a plugin manifest; names are unique ignoring case; the owner role and other companies' roles are refused. Owner plugin restrictions (`core.plugin_role_set`) and their underlying grants — including ambiguous pre-0019 plugin-view denies conservatively upgraded to `owner_switch` to prevent inherited-access bypass — are preserved across renames, unrelated edits, and omitted or `off` inputs, and cannot be cleared or raised through `core.role_save`; legacy non-plugin denies and new grid edits stay editable | `role.changed` |
| `core.role_assign` | `admin.roles` (All) | Implemented in core and `/admin/roles/assign`. Gives a person in the actor's company a same-company role or takes it away, including an invited person. The owner role, erased people, other companies' roles and other companies' people are refused; a repeat is a conflict | `person.role_changed` |
| `core.roles_list` (read) | `admin.roles` (All) | Acting-company role cards with acting-company member counts, truthful effective grids (`off` overrides any shadowed grant), owner-restricted capabilities, and same-company staff choices for `/admin/roles`; no audit row | (none) |
| `core.group_save` | `admin.roles` (All) | Implemented in core and `/admin/groups/save`. Creates a group or renames a same-company group; names are unique ignoring case; other companies' groups are refused as not found. A group is a named set of people; it adds no grants or inheritance | `group.changed` |
| `core.group_member_set` | `admin.roles` (All) | Implemented in core and `/admin/groups/member`. Adds or removes one non-erased person in the actor's company in a same-company group; erased people, other companies' people, unknown groups and other companies' groups are not found, a repeat is a conflict | `group.member_changed` |
| `core.groups_list` (read) | `admin.roles` (All) | Acting-company groups with their acting-company non-erased members, and acting-company staff choices for `/admin/groups`; no audit row | (none) |
| `core.view_as` | `admin.roles` (All) | Implemented in core and `/admin/view-as`. Read-only preview of a person's effective plugins and capability levels in the actor's company, computed from stored rows with the same rule the server applies. Never signs in as them or runs any action as them; erased people and other companies' people are not found | `person.viewed_as` |
| `core.plugin_toggle` | `superadmin` | POST `/api/plugins` changes one switch or reports blocking dependencies | `plugin.toggled` |
| `core.plugin_role_set` | `superadmin` | Implemented in core and `/admin/plugins`. Restricts or restores one plugin for one same-company role (a `<plugin>.view` deny). Refuses owner roles and foreign roles; previews and reports dependent live plugins unless acknowledged | `plugin.role_changed` |
| `core.brand_update` | `superadmin` | Implemented in core. Updates company display name, contrast-checked accent colour and optional PNG logo in `brand_override` | `brand.changed` |
| `core.activity_list` (read) | `superadmin` | Bounded, keyset-paginated read of the caller company's audit references (`actor`, allow-listed `action` with `unknown` fallback, `subject`, UTC timestamp); never reads values, snapshots, names, free text or event payloads; no audit row. Rendered in sentences at `GET /admin/activity` | (none) |
| `core.event_fan_out` | event worker | Atomically creates one `event_delivery` per un-fanned company event and matching trusted subscriber derived from the plugin registry (`UNIQUE (event_id, subscriber)`), stamps `event.fanned_out_at`, and leaves events un-fanned if no listeners are registered | audit only |
| `core.event_delivery_claim` | event worker | Atomically quarantines expired final-attempt leases (`attempts >= 8`, code-only `error_code`) and claims a bounded batch of pending or expired-lease deliveries for enabled plugins in the company under a fresh lease token and expiry using `SKIP LOCKED` | audit only |
| `core.event_delivery_renew` | event worker with current lease | Extends an active pending delivery lease when the company and unexpired lease token match | audit only |
| `core.event_delivery_release` | event worker with current lease | Releases an active pending delivery lease back to pending when `attempts < 8`, or quarantines exhausted deliveries (`attempts >= 8`) with a code-only `error_code` | audit only |
| `core.event_delivery_ack` | event worker with current lease | Marks a leased pending delivery `delivered` when company and unexpired lease token match and a matching durable `(company_id, event_id, subscriber)` `event_receipt` exists; refuses missing or mismatched receipts | audit only |
| `core::scheduler::delegate` / `revoke` | session, called inside an authorised plugin action | Records or withdraws one explicit go-ahead (`scheduler_delegation`) that lets a subject such as a duty act as the delegating person for one revision, project and assignee. A new go-ahead revokes the old one; the assignee must be an active person in the same company | with the calling action |
| `run_scheduled` (`AuthorityKind::Scheduled`) | scheduler worker with a live delegation | Runs only `my_work.duty_occurrence` and `projects.task_create_scheduled` as the delegator, using their grants and scope at that moment. Refuses a revoked, changed or stale delegation, an inactive delegator, a revoked grant, another company or a switched-off plugin, writing nothing. No session or HTTP path reaches it | one audit entry naming the delegator |
| `core.intake_connect` | `admin.settings` (company-wide) | Connect a web form or Meta lead-ads source for a plugin. Generates a secret, shown once and stored only sealed with `FIELD_KEY`. Names are unique per company | `intake_source.connected` |
| `core.intake_delivery_purge` | `admin.settings` (company-wide) | Remove, by hand, intake delivery records older than the number of days given (at least 7). Nothing is removed automatically | `intake_delivery.purged` |
| `core.intake_revoke` | `admin.settings` (company-wide) | Revoke a source. Requests signed with its secret are refused from then on | `intake_source.revoked` |
| `run_signed` (`AuthorityKind::SignedSource`) | a request whose HMAC signature matches a live source | Runs only the actions in `SIGNED_ACTIONS` (`leads.intake` and `whatsapp.webhook_receive`), as the person who connected the source, with their grants and scope at that moment. Refuses a bad signature, a revoked source, an inactive person, a lost grant or a switched-off plugin, writing nothing. Every refusal looks the same to the sender | one audit entry naming the connecting person |
| `core::files::reserve` | session, called inside an authorised plugin action | Holds quota for one file of 1 byte to 10 MiB under a lock on the caller's company row, so concurrent reservations cannot both pass; refuses with `Conflict` over the company's `file_quota_bytes` (default 1 GiB) | with the calling action |
| `core::files::quarantine` / `mark_ready` | same | `quarantine` records the detected type and random final key of staged bytes whose size matches the reservation; `mark_ready` accepts only the key the bytes were moved to, only from `quarantined`. Both are idempotent; another company's file is `NotFound` | with the calling action |
| `core::files::fail` / `expire_reserved` / `info` | same | `fail` gives up a file that is not `ready` and releases its quota; `expire_reserved` fails reservations older than a limit (at least 60 seconds); `info` returns size and state only | with the calling action |
| `core::files::promote_bytes` | called between two transactions | Moves staged bytes to their final key without replacing anything, only after a `Clean` scan. `Infected`, `Unavailable` or a taken key leave the staged bytes in place. `core::files::scan` speaks the clamd `INSTREAM` protocol over the socket in `SCAN_SOCKET` (30 s limit) and answers `Unavailable` for anything but an explicit `stream: OK`; `PrivateStagingDir::adopt`, `PrivateObjectDir::adopt` and the `open_*` readers re-verify bytes that an earlier request wrote | none (no database) |
| `core.event_delivery_defer_disabled` | event worker with current lease | Releases an active leased delivery for a currently disabled plugin back to `pending` while refunding the attempt (`attempts - 1`, minimum `0`) without quarantining even on attempt 8 | audit only |
| `core.event_delivery_retry` | event worker with current lease | Releases a leased pending delivery with capped exponential backoff and code-only `error_code` when `attempts < 8`, or quarantines it on final attempt (`attempts >= 8`) | audit only |
| `core.event_delivery_quarantine` | event worker with current lease | Immediately quarantines a leased pending delivery (e.g. poison or unknown payload version) with a code-only `error_code` | audit only |
| `core.event_receipt_record` | event consumer with current lease | Atomically records an append-only `event_receipt` for `(event_id, subscriber)` bound to an active delivery lease for an enabled registered plugin, or returns the prior receipt on duplicate delivery | audit only |
| `core.event_delivery_replay` | `admin.settings` (All) | Re-queues one quarantined delivery in the caller's company back to `pending` with attempts reset to zero | audit only |

## my_work

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `my_work.list` | self | Today, week, month, overdue for the caller | — |
| `my_work.team_list` | `my_work.team` (Team/All) | Done, due and overdue counts per person | — |
| `my_work.duty_save` | `my_work.duties` | Creates or edits a daily, weekly or monthly duty with an optional destination project. The assignee must be inside the caller's scope. A change to what the duty does raises its revision and withdraws any go-ahead | `duty.changed` |
| `my_work.task_complete` | owner of task | Marks done | `task.completed` |
| `my_work.task_reconcile` | `my_work.view` (All) and `projects.view` (All) | Server-only: applies one trusted current task snapshot to `my_work_task_projection` atomically using `decide_reconciliation` and monotonic revision checks; clears assignment and due date on completion; refuses deserialized, stale, or duplicate inputs | `task.reconciled` (version 1 typed payload: `company_id`, `revision`) |
| `my_work.task_consume` | event consumer with active `my_work` lease | Server-only (not yet manifest-activated): binds a verified active lease, company, stored task subject and source kind (`task.created`, `task.updated`, `task.moved`) to server-derived current task state; applies monotonic projection updates or removal, records `event_receipt` in the same transaction, and handles duplicate/stale deliveries without losing newer revisions | `task.reconciled` (version 1 typed payload: `company_id`, `revision`, omitted on duplicate or stale no-op) |

## projects

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `projects.project_save` | `projects.edit` | Create or edit a project with dates and members. The caller owns a new project. Every member and the project owner must be inside the caller's scope (own, team, all). Members replace the old list | `project.created`, `project.updated` |
| `projects.task_save` | `projects.edit` | Create or edit a dated task on a project and give it to one of the project's members. The caller must be a member or cover the owner, and cover the assignee. Starts `revision` at 1 on create and increments it under the task lock on edit | `task.created`, `task.updated` (version 1 typed payload: `company_id`, `revision`) |
| `projects.checklist_add` | `projects.edit` | Add a checklist item to a task. The caller must be a member of the project or cover its owner | `checklist.changed` |
| `projects.checklist_complete` | `projects.edit` | Tick a checklist item off, or put it back. Same access as adding | `checklist.changed` |
| `projects.comment_add` | `projects.edit` | Add a comment to a task. The caller must be a member of the project or cover its owner. The text is never written to the audit trail or event | `comment.added` |
| `projects.task_move` | `projects.edit` | Move a task between the board columns to do, doing and done. The caller must be a member of the project or cover its owner. Increments `revision` under the task lock when the column changes and returns the new column so a screen can redraw without reloading | `task.moved` (version 1 typed payload: `company_id`, `revision`; not emitted and `revision` unchanged when the card is dropped where it already is) |
| `projects.task_list` | `projects.view` (own, team, all) | List tasks with filters on project, assignee, column and overdue, earliest due first, at most 200. Own sees projects the caller belongs to; team adds projects owned by or tasks assigned to a team mate; all sees everything | — |
| `projects.calendar` | `projects.view` (own, team, all) | The caller's tasks due in one month (`YYYY-MM`), grouped by due day, plus today's date in the company's timezone. Same scope rules as `projects.task_list` | — |
| `projects.time_log` | `projects.view`, and the caller must be the task's assignee | Log 1 to 1440 minutes against a task for a day that is not in the future. A person's day cannot exceed 24 hours | `time.logged` |

## leads

| Action | Capability | Does | Events |
| `leads.pipeline_save` | `leads.edit` | Create or edit a pipeline and replace its stages in order. Company-wide scope only. The first stage is open, and there is at least one won and one lost stage. Names are unique per company. A stage that still holds leads cannot be removed | `pipeline.created`, `pipeline.updated` |
| --- | --- | --- | --- |
| `leads.source_save` | `leads.edit` | Create or rename a lead source. Company-wide scope only. Names are unique per company | `source.created`, `source.updated` |
| `leads.lead_capture` | `leads.edit` | Add a lead in the first stage of a pipeline with a name, an email or phone, and a required next follow-up (today or later in the company's time zone). The owner is the caller unless another person inside the caller's scope is named, or `round_robin` hands it to the next eligible person in turn (company-wide scope only; eligible means active, holds `leads.edit`, not switched off) | `lead.created`, `lead.duplicate_flagged` |
| `leads.duplicates_of` | `leads.view` (Own/Team/All) | Lists the leads flagged as sharing a normalised email address or phone number with this one, limited to leads whose owner is in scope. Capture flags duplicates and raises `lead.duplicate_flagged`; it never blocks or merges | — |
| `leads.lead_merge` | `leads.edit` (Own/Team/All) | Folds one lead into another in the same pipeline. The caller's scope must cover both owners. The kept lead gains any email or phone it lacked; the merged lead stays as a record pointing at it, with no follow-up. Its contact log stays readable through the kept lead (`leads.history`) | `lead.merged` |
| `leads.lead_reassign` | `leads.edit` (Own/Team/All) | Hands one lead to another active person of the company. The caller's scope must cover both the current and the new owner. Refused for a merged lead or when the owner is unchanged. The follow-up date stays with the lead | `lead.reassigned` |
| `leads.lead_erase` | `leads.edit` (Own/Team/All) | Erases a lead's personal data on request: name becomes "Erased lead", email, phone and their normalised forms are cleared, contact notes become "Erased", and an open lead is closed as lost. The row, owner, dates and merge links stay. Leads merged into it are erased too, so the caller's scope must cover all their owners; a lead that was itself merged into another is refused (erase the kept lead). Repeating it changes nothing | `lead.erased` |
| `leads::erase::export` (read, `leads.view`) | the caller's scope must cover every owner involved | Everything held about a lead and the leads merged into it, with its contact log, for answering a data-subject request | none |
| `leads.import_csv` | `leads.edit` | Import a CSV (up to 1 MiB and 1,000 rows) into the first stage of a pipeline. The caller maps the name, email and phone columns by header and sets one follow-up date for every lead. Good rows become leads and duplicates are flagged; bad rows are reported by line with a reason and nothing else changes. `round_robin` needs company-wide scope. One audit entry for the whole import | `lead.created`, `lead.duplicate_flagged` per lead |
| `leads.intake_target_save` | `leads.edit` (company-wide) | Say which pipeline, and which lead source, a connected intake source files into | `intake_target.saved` |
| `leads.intake` | signed source (`run_signed`) | File one lead from a signed web form (`POST /intake/leads/{source}/form`, header `X-Signature-256`) or from a Meta lead fetched by id. Claims the delivery id so a repeat files nothing; flags duplicates; goes to staff in turn when the connecting person has company-wide scope; due today | `lead.created`, `lead.duplicate_flagged` |
| `leads.lead_find_by_phone` (call, caller `whatsapp` only) | `leads.view`, current grant and scope | Returns `{lead: uuid or null}`: the newest unmerged lead of the caller's company with this phone number whose owner the caller's scope covers. A malformed number is Invalid | none |
| `leads.followup_set_automated` (call, caller `automation` only) | `leads.edit`, current grant and scope | Sets the next follow-up (today or later) on one open lead of the caller's company, for a rule running as its creator. Setting the same date again changes nothing. A lead outside scope is Denied, a merged or closed lead Conflict, an unknown lead NotFound | `followup.set` |
| `leads.lead_stage_kind` (call, caller `automation` only) | `leads.view`, current grant and scope | Returns `{kind: "open" \| "won" \| "lost"}`, the kind of the lead's stage, for a rule's condition. A lead outside scope is Denied, a merged lead Conflict, an unknown lead NotFound | none |
| `leads.stage_move` | `leads.edit` (Own/Team/All) | Moves stage; requires next follow-up unless closed | `lead.stage_changed` |
| `leads.followup_set` | `leads.edit` | Sets the next follow-up date (today or later) on an open lead. A closed lead is refused | `followup.set` (`followup.due` when due) |
| `leads.log_contact` | `leads.edit` | Logs a call, message, meeting or note with a date that is today or earlier. Does not move the follow-up | `lead.contacted` |
| `leads.radar` | `leads.view` (Own/Team/All) | Open leads in scope whose follow-up is overdue or that have had no contact for 14 days, oldest follow-up first | — |

## people

All actions bind the caller's company, return `NotFound` for another company's records, and leave the database unchanged when refused. Identity numbers, document names and approval tokens never reach events or audit entries.

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `people.employee_save` | `people.edit` (Own/Team/All) | Create or update a person's staff profile: job title, manager, country, start date. The person must be inside the caller's scope | `employee.joined`, `employee.updated` |
| `people.employee_end` | `people.edit` | Record the last day of employment once; the profile stays for history | `employee.left` |
| `people.identity_set` | `people.identity` | Seal a person's ID number and national insurance number with field encryption (`backbone_core::fields`, bound to table, column and row). Absent fields stay as they are | `identity.changed` |
| `people.identity_reveal` | `people.identity` | Return one identity number in the clear to a holder in scope; audited because it is an action. Screens and reads only show a masked value | `identity.revealed` |
| `people.document_reserve` | `people.edit` | Hold quota for a staff document (core `file_object`, quarantine from #355) and link it to a staff profile in scope. The file is unreadable until core marks it ready | `document.reserved` |
| `people.document_download` | `people.view` | Authorise one download of a ready document for a person in scope (own staff may read their own); returns the file id, never a path | `document.downloaded` |
| `people.document_unlink` | `people.edit` | Take a document off a profile; the row and file are kept (retention decides removal) | `document.unlinked` |
| `people.document_stage` | `people.edit` | Quarantine the staged bytes of a reserved document under a fresh object key (same steps as `projects.attachment_stage`); nothing is readable yet | `document.staged` |
| `people.document_publish` | `people.edit` | The scan was clean and the bytes are in place: the document becomes readable. Repeating it does nothing | `document.published` |
| `people.document_abandon` | `people.edit` | The upload failed or did not scan clean: release the quota and take the document off the profile. A readable document is never abandoned | `document.abandoned` |
| `people.check_in` | `people.attend` (Own) | Web check-in for the caller; refused with a conflict while a check-in is still open, even for two simultaneous requests | `attendance.marked` |
| `people.check_out` | `people.attend` (Own) | Close the caller's open check-in; conflict when nothing is open | `attendance.marked` |
| `people.leave_type_save` | `people.configure` (All) | Create or edit a leave type: name (unique ignoring case), paid or unpaid, default yearly days | `leave_type.saved` |
| `people.holiday_add` / `people.holiday_remove` | `people.configure` (All) | Add or remove a public holiday for a country (two capital letters) and date; one per country and date | `holiday.added`, `holiday.removed` |
| `people.leave_balance_set` | `people.edit` | Set a person's yearly allowance for one leave type; never below the days already pending or approved | `leave_balance.set` |
| `people.leave_request` | `people.leave` (Own) | Request leave for the caller. Whole working days (Monday to Friday minus the person's country holidays) must fit the remaining allowance and not overlap another pending or approved request | `leave.requested` |
| `people.leave_decide` | `people.approve` (Team/All) | Approve or decline a pending request of someone in scope. Never one's own; a decision is final; approval re-checks the allowance | `leave.decided` |
| `people.approval_link_issue` | `people.approve` | Create a single-use link bound to one named approver and one pending request, valid 1 to 168 hours; stores only the SHA-256 of the token and returns the token once; queues one email to the approver (outbox, same transaction; an approver without an address is `Invalid` and nothing is written) | `approval_link.issued` |
| `people.approval_link_use` | `people.approve` (Team/All) | The named approver, signed in, decides the request with the link. The token is spent by one atomic `UPDATE ... WHERE used_at IS NULL AND expires_at > now() RETURNING`; unknown, used, expired and someone else's links are all `NotFound`; the approver's current authority over the requester is checked, and a refusal leaves the link unspent | `leave.decided` |
| `people.employee_list`, `people.employee_get` (reads) | `people.view` | Staff in scope; identity numbers masked and shown only to holders of `people.identity` in scope | (none) |
| `people.recent_attendance` (read) | `people.attend` (own) or `people.view` | One page of 20 attendance rows, newest first. Another person's rows need `people.view` over them; another company's person and one outside scope are `NotFound` | (none) |
| `people.is_checked_in` (read) | `people.attend` | Whether the caller has an open check-in, so the page offers the right button | (none) |
| `people.balances` (read) | `people.leave` (own) or `people.view` | A person's allowance, taken and waiting days per leave type for a year (the company's current year by default) | (none) |
| `people.leave_types`, `people.holidays`, `people.holiday` (reads) | `people.leave` or `people.configure`; holidays `people.configure` | Leave types by name; public holidays latest first, 20 a page | (none) |
| `people.my_requests` (read) | `people.leave` | One page of the caller's own leave requests, latest first | (none) |
| `people.pending_decisions` (read) | `people.approve` (Team/All) | One page of pending requests the caller may decide; never their own | (none) |
| `people.list_documents`, `people.people_without_profile` (reads) | `people.view`, `people.edit` | Ready documents on a profile in scope; people the caller may create a profile for | (none) |

## payroll

Every payroll action acts for the whole company, so each needs its capability at scope `All`; a narrower grant is refused. Salary and bank details are sealed with `backbone_core::fields` and never appear in events, audit entries or `Debug` output. Money is whole minor units. Nobody who created, changed, calculated or submitted a run may approve it, and a locked run never changes again (the actions refuse, and database triggers refuse writes that bypass them).

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `payroll.pay_item_save` | `payroll.setup` | Create or edit a named formula (`earning` or `deduction`). The formula must parse in the pay-item grammar and may read only `salary`, an input or an item before it; the name never changes | `pay_item.saved` |
| `payroll.salary_set` | `payroll.setup` | Set a person's monthly salary and, optionally, bank account and sort code, all sealed. Absent bank fields stay as they are | `salary.changed` |
| `payroll.salary_reveal` | `payroll.setup` | Return one sealed pay detail in the clear; audited because it is an action | `salary.revealed` |
| `payroll.run_create` | `payroll.run` | Start the draft run for a month (`YYYY-MM`); one run per company and month | `payroll.drafted` |
| `payroll.run_input_set` | `payroll.run` | Supply or replace one whole-number input (hours, minor units) for one paid person on a draft run; marks the calculation out of date | `run_input.set` |
| `payroll.run_calculate` | `payroll.run` | Evaluate every active pay item for every paid, active person and store sealed workings as a new revision; returns the totals. Refuses (never guesses) on a missing input, a formula error or negative pay | `payroll.calculated` |
| `payroll.run_submit` | `payroll.run` | Send a calculated, up-to-date draft to review | `payroll.submitted` |
| `payroll.run_reopen` | `payroll.approve` | Send a run in review back to draft | `payroll.reopened` |
| `payroll.run_approve` | `payroll.approve` | Approve a run in review. Refused for anyone who prepared it | `payroll.approved` |
| `payroll.run_lock` | `payroll.approve` | Lock an approved run for good; changes need a correction run | `payroll.locked` |
| `payroll.export_csv` | `payroll.run` | Write the locked run's figures and bank details as the provider CSV (cells that start like a formula are neutralised); keeps an export record. No statutory filing | `payroll.exported` |
| `payroll.run_list`, `payroll.pay_item_list`, `payroll.payslip_view`, `payroll.payslip_pdf` (reads) | `payroll.view` | All scope: every run with totals, the pay items, any payslip. Anyone else: only approved or locked runs that include them, without totals, and only their own payslip (team scope adds team mates). Payslip PDF prints every formula, what it read and its result | (none) |
| `payroll.run_detail`, `payroll.staff_pay`, `payroll.paid_people`, `payroll.this_month`, `payroll.view_scope` (reads for the screens) | `payroll.view` (run detail, scope), `payroll.setup` (staff pay), `payroll.run` (paid people, this month); all scope | One run with its state, preparers, approver, locker, totals, per-person lines and inputs; every active person with which pay details are saved (yes or no, never the values); people who can be given inputs; the current month; the caller's view scope | (none) |
| Screens `/app/payroll/...` (posted actions `pay_item_save`, `salary_set`, `run_create`, `run_input_set`, `run_calculate`, `run_submit`, `run_reopen`, `run_approve`, `run_lock`; downloads `download/slip_<run>_<person>` and `download/csv_<run>`) | the action's own | Each posted name runs the action of the same name as the signed-in caller; the screen decides nothing. The payslip PDF is `payroll.payslip_pdf` and the provider CSV is `payroll.export_csv` (audited, recorded), served through the file hooks | the action's own |

## whatsapp

Decision [0046](decisions/0046-whatsapp-and-reports.md). Nothing here reaches Meta: sends go to a stand-in until the owner supplies credentials and a Meta sender exists. The inbox is shared by the company, so scope does not narrow it. Numbers are stored as a keyed hash and a sealed copy; the inbox shows the last four digits.

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `whatsapp.settings_save` | `whatsapp.manage` (All) | Number id, business account, sealed access token, hashed verify token, webhook source, mode `stand_in` or `live` (live needs a token) | `whatsapp.settings_saved` |
| `whatsapp.template_save` | `whatsapp.manage` (All) | Records a template and Meta's approval state; placeholders must run `{{1}}`, `{{2}}`... | `whatsapp.template_saved` |
| `whatsapp.optin_record` | `whatsapp.send` | Finds or makes the contact and records consent with source and notice version in the core marketing tables. Refused (`Conflict`) for a suppressed number | `whatsapp.optin` |
| `whatsapp.optout_record` | `whatsapp.send` | Withdraws consent and suppresses the number for good | `whatsapp.optout` |
| `whatsapp.send_template` | `whatsapp.send` | Queues an approved template with the right number of values. `Denied` without a live opt-in or for a suppressed number; `Conflict` if WhatsApp is not connected | `whatsapp.message_queued` |
| `whatsapp.reply` | `whatsapp.send` | Queues a free-form reply, only within 24 hours of the contact's last message to us (`Conflict` after), never to a suppressed number | `whatsapp.message_queued` |
| `whatsapp.webhook_receive` | signed source (`AuthorityKind::SignedSource`), acts as the person who connected it | One inbound message or status from Meta, once per Meta id. Stores the message, asks Leads for the lead through `leads.lead_find_by_phone`, and treats STOP (English words only: stop, unsubscribe, opt out) as an opt-out. A status never moves a message backwards | `whatsapp.message_received`, `whatsapp.message_status`, `whatsapp.optout` |
| `whatsapp.outbound_claim` | system | Takes the oldest queued message and leases it for two minutes. First marks failed (`no_longer_allowed`) every waiting reply outside the 24-hour window, template no longer approved, and message whose contact belongs to another company | none |
| `whatsapp.outbound_finish` | system | Records sent, retry (up to three attempts, then failed) or failed with a plain reason code | `whatsapp.message_sent` |
| `whatsapp.digest_send` (call, caller `reports` only) | the contact's opt-in | Queues the approved `owner_digest` template, with the digest text as its one value, to the number saved for a member of staff | `whatsapp.message_queued` |

Reads: the conversation list and one conversation need `whatsapp.view`. `inbound::receive` verifies the signature before anything is stored; `inbound::verify_challenge` answers Meta's address check. The worker hands queued messages to a `Sender` (`outbound::deliver_once`); the only one is `StandIn`, and a company set to `live` gets the failure `live_not_available`.

## finance

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `finance.customer_erase` | `finance.edit` (Own/Team/All) | Erases a customer's personal data on request: name, email, address and VAT number are cleared, recurring templates paused, waiting emails failed and the addresses on its invoice emails replaced. Issued invoices and credit records are kept with their bill-to copy (tax law). The caller types the customer's current name to confirm; repeating it changes nothing; an erased customer cannot be edited or billed | `customer.erased` |
| `finance.customer_save` | `finance.edit` | Add or edit a customer (scoped to its owner) | `customer.saved` |
| `finance.estimate_save` | `finance.edit` | Create or replace a draft estimate; VAT per line | `estimate.saved` |
| `finance.estimate_convert` | `finance.edit` | Turn an estimate into a draft invoice, once | `estimate.converted` |
| `finance.invoice_save` | `finance.edit` | Edit a draft invoice; an issued one is refused | `invoice.saved` |
| `finance.invoice_issue` | `finance.edit` | Give a draft the next company number and make it final | `invoice.issued` |
| `finance.invoice_credit` | `finance.edit` | Reverse an issued invoice with a numbered credit record, once | `invoice.credited` |
| `finance.invoice_send` | `finance.edit` | Queue an issued invoice (PDF attached) for email | `invoice.sent` |
| `finance.payment_record` | `finance.edit` | Payment against an issued invoice; never more than is owing | `payment.received` |
| `finance.overdue_mark` | `finance.edit` | Announce each newly overdue invoice once | `invoice.overdue` |
| `finance.recurring_save` | `finance.edit` | Create or replace a recurring template | `recurring.saved` |
| `finance.recurring_run` | `finance.edit` | Generate the draft invoices that are due, once per period | `invoice.generated` |

## automation

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `automation.rule_save` | `automation.edit` | WHEN / IF / THEN rule from dropdowns; runs as the person who saved it | `rule.changed` |
| `automation.rule_switch` | `automation.edit` | Turn a rule on or off | `rule.changed` |
| `automation.rule_test` | `automation.edit` | Dry run: each step and whether the tester may do it; nothing written | — |
| `automation.dead_letter_dismiss` | `automation.edit` | Mark a failed run as looked at only if the rule is in scope and the entry, run and rule agree on the company and rule ID | — |
| `automation.rules_run` | event consumer | Run enabled rules for one delivered event | steps' events |
| `automation.rule_run_scheduled` | event worker | Run one scheduled rule once per interval | steps' events |

## reports

Counts come from the core `event` table by kind, for a company-local day, week or month ([decision 0046](decisions/0046-whatsapp-and-reports.md)). Own counts events the person created, team counts people who share an active team with them, all counts the company. The company always comes from the caller. The counted kinds are the `KINDS` list in `crates/plugins/reports/src/queries.rs`; a kind with no plain-words label is not shown.

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `reports.digest_schedule` | `reports.edit` | Create, change or switch off one summary schedule: person, daily, weekly or monthly, email or WhatsApp, local time of day. One per person, frequency and channel. Own schedules need only the capability; setting one for someone else needs All scope and a person in the same company. A schedule's person never changes | `digest.scheduled` |
| `reports.digest_build` | `reports.edit` (own schedule, or All scope for another person's) | Builds the latest finished period of one schedule exactly once and queues it; returns the digest id, or nothing when it was already built, is not due yet (before the send time, switched off, or the period ended before the schedule existed). Counts follow the schedule person's own `reports.view` scope; a person who lost it gets a `skipped` row. The manual path, under a session; unattended building is `reports.digest_build_due` | `digest.built` |
| `reports.digest_build_due` | system authority (`reports.view` is a label only; no person can run it) | Builds every due digest across the enabled schedules of all companies, once per schedule and period, by the same code as `reports.digest_build`; returns how many it made. The company comes from each schedule row, never from the caller, and counts follow the schedule person's own current `reports.view` scope (a `skipped` row if they lost it). Input is empty. Audited as the system; the worker runs it every minute | `digest.built` |
| `reports.digest_mark` | system authority (`reports.view` is a label only) | Records how delivering one digest went: `{digest, outcome: sent or failed}`. Only a `queued` or `handed_over` digest changes (otherwise `NotFound`), so a racing worker changes nothing; a failed digest is not retried. Writer of the final status besides the two sends below | `digest.sent` (on sent) |
| `reports.digest_email_queue` | system authority (`reports.view` is a label only) | Hands one `queued` email digest to the shared outgoing queue: `{digest, subject, body}` (rendered by the worker with the brand kit) becomes one `rendered` outbox message to the schedule's person, and the digest becomes `handed_over` holding the message id, in one transaction. A person who is inactive or has no address, text the queue refuses, a schedule that is switched off, or counts that no longer match the person's current `reports.view` scope, is `Invalid` and changes nothing; a digest that is no longer queued, or is a WhatsApp one, is `NotFound`. No person can run it | none |
| `reports.digest_whatsapp_send` | system authority (`reports.view` is a label only) | Hands one queued WhatsApp digest to the call `whatsapp.digest_send`, passing the company read from the digest's schedule row; the call sends to a number that has opted in and refuses any other, which leaves the digest queued. A schedule that is switched off, or counts that no longer match the person's current `reports.view` scope, is `Invalid`. Marks it sent in the same transaction. No person can run it | `digest.sent` |
| `reports.dashboard` (read) | `reports.view` (own, team, all) | Counts of the listed event kinds for today, this week and this month. Role dashboards are this one screen at `/app/reports`, which also lists the caller's schedules | none |

Delivery lives in `deliver.rs`: `render_email` (plain words from the brand kit's labels and name, counts only), `due_digests`, `hand_over_email`/`deliver_emails` (render and call `reports.digest_email_queue`; reports no longer talks SMTP), `settle_emails` (copies the outgoing queue's outcome onto `handed_over` digests: `sent` once the worker handed the message to the relay, `failed` once the queue gave up), `deliver_whatsapp`, `deliver_queued`, and `mark` (runs `reports.digest_mark`). A digest's status is `queued`, `handed_over` (in the outgoing queue, not yet sent), `sent`, `failed` or `skipped`. The four system actions are on the closed `SYSTEM_ACTIONS` list in core ([decision 0046](decisions/0046-whatsapp-and-reports.md) point 11), so the app's one loop (`start_digest_delivery`) runs every minute with no session: it builds due digests, settles finished email ones, queues new email ones (the worker's mail loop sends them when `SMTP_RELAY` and `SMTP_FROM` are set; until then they wait in the queue), and sends queued WhatsApp digests. Failures print a short code only. Known gap: screens have no form block yet, so schedules are shown but set through the action.
