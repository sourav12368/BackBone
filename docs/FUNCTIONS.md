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
| `core.password_reset` | email code and fresh TOTP | Change the password and revoke all sessions | `password.changed` |
| `core.person_export` | active person's session | Download the person's current core data as JSON and CSV in a ZIP; include only self-owned reset timestamps and allowlisted status history, never reset secrets or worker state | audit only |
| `core.person_export_admin` | `admin.people` (All) | Download another person's core data as the same JSON and CSV ZIP, including a person whose account is inactive; refuses an anonymised person and leaves the audit row free of personal values. The export-row cap and background job are handled in the export-limit work | `person.exported` |
| `core.consent_record` | self | Record the caller's consent for a purpose with the version of the notice shown; the server records how it was captured (`web_self_service`), and a duplicate active consent is a conflict | `consent.given` |
| `core.consent_withdraw` | self | Withdraw the caller's active consent for a purpose; a purpose with no active consent is not found | `consent.withdrawn` |
| `core.consent_list` | self session | List the caller's own consent records with purpose, capture method, notice version and dates | read only |
| `core.regional_save` | `admin.settings` (All) | Updates company locale, time zone, currency and week start | `settings.changed` |
| `core.person_invite` | `admin.people` (All) | Implemented in core and `/admin/people/invite`. Creates a person in the caller's company with status `invited` from a name and email; a duplicate email (any case) is a conflict. Sending the invite link and accepting it are not part of this action | `person.invited` |
| `core.people_list` (read) | `admin.people` (All) | Lists everyone in the caller's company not yet erased, with status, owner/legal-hold flags and role names; no audit row, like other list reads | (none) |
| `core.person_deactivate` | `admin.people` (All) | Implemented in core and `/admin/people/{id}/deactivate` (with explicit confirmation). Deactivates another person in the same company (protecting self and the last active owner), deletes pending password resets, ends all sessions and keeps history | `person.deactivated` |
| `core.person_erase` | `admin.people` (All) | Implemented in core and `/admin/people/{id}/erase` (rate-limited). Anonymises another non-owner in the actor's own company while the actor is active, after a second confirmation (current email), a fresh single-use authenticator code from the caller and a recorded reason; other companies' people, erased people and owners are refused without writing, events, audit or disclosing holds or retention; refused while a legal hold or a legal-obligation retention rule applies; removes credentials/access, detaches consent, records Article 19 notifications and leaves event history untouched | `person.erased` |
| `core.person_hold_set` | `admin.people` (All) | Sets or releases a legal hold for another non-erased person in the actor's own company with a required reason, as an append-only record; other companies' people and erased people are refused without writing; blocks erasure while held | `person.hold_changed` |
| `core.retention_save` | `admin.settings` (All) | Creates or updates one retention period for a type in the closed set, requires a justification and appends a revision; saving never deletes | `retention.changed` |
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
| `core.intake_delivery_purge` | `admin.settings` (company-wide) | Remove intake delivery records older than the `intake_deliveries` retention period; refuses while that rule is not in force | `intake_delivery.purged` |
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
| `leads.stage_move` | `leads.edit` (Own/Team/All) | Moves stage; requires next follow-up unless closed | `lead.stage_changed` |
| `leads.followup_set` | `leads.edit` | Sets the next follow-up date (today or later) on an open lead. A closed lead is refused | `followup.set` (`followup.due` when due) |
| `leads.log_contact` | `leads.edit` | Logs a call, message, meeting or note with a date that is today or earlier. Does not move the follow-up | `lead.contacted` |
| `leads.radar` | `leads.view` (Own/Team/All) | Open leads in scope whose follow-up is overdue or that have had no contact for 14 days, oldest follow-up first | — |

## people

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `people.check_in` / `people.check_out` | self | Web attendance | `attendance.marked` |
| `people.leave_request` | self | Request leave | `leave.requested` |
| `people.leave_decide` | `people.approve` (Team/All), or signed one-time link | Approve or reject | `leave.decided` |

## payroll

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `payroll.pay_item_save` | `payroll.setup` | Named formula, e.g. `base * days_present / working_days` | `pay_item.changed` |
| `payroll.run_draft` | `payroll.run` | Calculates all payslips for a month with workings | `payroll.drafted` |
| `payroll.run_approve` | `payroll.approve` | Approves draft | `payroll.approved` |
| `payroll.run_lock` | `payroll.approve` | Locks month; changes need a correction run | `payroll.locked` |
| `payroll.payslip_view` | self, or `payroll.view` | Payslip with line-by-line workings, PDF | — |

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
| `whatsapp.outbound_claim` | system | Takes the oldest queued message and leases it for two minutes | none |
| `whatsapp.outbound_finish` | system | Records sent, retry (up to three attempts, then failed) or failed with a plain reason code | `whatsapp.message_sent` |
| `whatsapp.digest_send` (call, caller `reports` only) | the contact's opt-in | Queues the approved `owner_digest` template, with the digest text as its one value, to the number saved for a member of staff | `whatsapp.message_queued` |

Reads: the conversation list and one conversation need `whatsapp.view`. `inbound::receive` verifies the signature before anything is stored; `inbound::verify_challenge` answers Meta's address check. The worker hands queued messages to a `Sender` (`outbound::deliver_once`); the only one is `StandIn`, and a company set to `live` gets the failure `live_not_available`.

## finance

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `finance.estimate_save` | `finance.edit` | Create or edit estimate | — |
| `finance.invoice_issue` | `finance.edit` | Numbered invoice, tax lines, PDF | `invoice.issued` |
| `finance.payment_record` | `finance.edit` | Payment against invoice | `payment.received` |

## automation

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `automation.rule_save` | `automation.edit` | WHEN / IF / THEN rule from dropdowns | `rule.changed` |
| `automation.rule_test` | `automation.edit` | Dry run against a sample record | — |

## reports

Counts come from the core `event` table by kind, for a company-local day, week or month ([decision 0046](decisions/0046-whatsapp-and-reports.md)). Own counts events the person created, team counts people who share an active team with them, all counts the company. The company always comes from the caller. The counted kinds are the `KINDS` list in `crates/plugins/reports/src/queries.rs`; a kind with no plain-words label is not shown.

| Action | Capability | Does | Events |
| --- | --- | --- | --- |
| `reports.digest_schedule` | `reports.edit` | Create, change or switch off one summary schedule: person, daily, weekly or monthly, email or WhatsApp, local time of day. One per person, frequency and channel. Own schedules need only the capability; setting one for someone else needs All scope and a person in the same company. A schedule's person never changes | `digest.scheduled` |
| `reports.digest_build` | `reports.edit` (own schedule, or All scope for another person's) | Builds the latest finished period of one schedule exactly once and queues it; returns the digest id, or nothing when it was already built, is not due yet (before the send time, switched off, or the period ended before the schedule existed). Counts follow the schedule person's own `reports.view` scope; a person who lost it gets a `skipped` row. The manual path, under a session; unattended building is `reports.digest_build_due` | `digest.built` |
| `reports.digest_build_due` | system authority (`reports.view` is a label only; no person can run it) | Builds every due digest across the enabled schedules of all companies, once per schedule and period, by the same code as `reports.digest_build`; returns how many it made. The company comes from each schedule row, never from the caller, and counts follow the schedule person's own current `reports.view` scope (a `skipped` row if they lost it). Input is empty. Audited as the system; the worker runs it every minute | `digest.built` |
| `reports.digest_mark` | system authority (`reports.view` is a label only) | Records how delivering one `queued` digest went: `{digest, outcome: sent or failed}`. Only a queued digest changes (otherwise `NotFound`), so a racing worker changes nothing; a failed digest is not retried. The only writer of digest status besides the WhatsApp send below | `digest.sent` (on sent) |
| `reports.digest_whatsapp_send` | system authority (`reports.view` is a label only) | Hands one queued WhatsApp digest to the call `whatsapp.digest_send`, passing the company read from the digest's schedule row; the call sends to a number that has opted in and refuses any other, which leaves the digest queued. Marks it sent in the same transaction. No person can run it | `digest.sent` |
| `reports.dashboard` (read) | `reports.view` (own, team, all) | Counts of the listed event kinds for today, this week and this month. Role dashboards are this one screen at `/app/reports`, which also lists the caller's schedules | none |

Delivery lives in `deliver.rs`: `render_email` (plain words from the brand kit's labels and name, counts only), `due_digests`, `send_email`/`deliver_emails` (any `lettre` transport, so tests use the stub), `deliver_whatsapp`, `deliver_queued`, and `mark` (runs `reports.digest_mark`). The three system actions are on the closed `SYSTEM_ACTIONS` list in core ([decision 0046](decisions/0046-whatsapp-and-reports.md) point 11), so the app's one loop (`start_digest_delivery`) runs every minute with no session: it builds due digests, sends queued email through the same SMTP relay settings as password reset (when configured), and sends queued WhatsApp digests. Failures print a short code only. Known gap: screens have no form block yet, so schedules are shown but set through the action.
