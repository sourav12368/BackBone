# Ubiquitous language

One meaning per word, in code, on screen and in docs. Code uses the **Code name**. Screens use the **Default label**, which each client can rename in `brand/voice.toml`.

## Platform

| Code name | Default label | Meaning |
| --- | --- | --- |
| `Install` | (not shown) | One client's Backbone: one server, one database, one brand |
| `Company` | Company | The client organisation running an install |
| `SuperAdmin` | Owner | Full control of an install: plugins, brand, all permissions |
| `Admin` | Admin | Manages people, roles and settings for the company |
| `simple` | Simple view | Owner-only way to see the settings: icon cards and very short words. In it, a role is a "job type" and staff are "workers" |
| `Person` | Staff member | Anyone who signs in. Has one or more roles |
| `Role` | Role | A named bundle of permissions, shown as a card in plain words |
| `Group` | Group | An exception on top of roles, for a few people |
| `Permission` | Access | What a role can do in a plugin: None, Own, Team, All, Edit |
| `Scope` | (not shown) | Own, Team or All: which records a permission covers |
| `Plugin` | Feature | A switchable part of Backbone, such as Leads or Payroll |
| `Action` | (not shown) | One server-side operation with validation, permission, audit |
| `Event` | (not shown) | A row recording that something happened; workers react to it |
| `LegalHold` | Legal hold | A recorded instruction to keep one person's records; blocks erasure until it is released with a reason |
| `Erasure` | Erasure | Irreversibly anonymising one person's account after a second confirmation and a recorded reason |
| `AuditEntry` | Activity | A permanent record of who did what, when |
| `BrandKit` | Branding | The `brand/` folder: name, logos, tokens, wording |
| `OutgoingMessage` | Outgoing message | One email waiting in the shared queue for the worker to send. Its address is read from the person at send time, and its text is kept only until it is sent |
| `StaffInvitation` | Invitation | A single-use expiring onboarding record linked to an outgoing invitation message. Stores only a proof digest and, after mailbox proof, a pending encrypted authenticator seed; deleted on activation, resend, cancellation or expiry |

## Work

| Code name | Default label | Meaning |
| --- | --- | --- |
| `Task` | Task | A one-off piece of work with an owner and due date |
| `Duty` | Recurring duty | Work that repeats daily, weekly or monthly; creates tasks |
| `Project` | Project | A group of tasks with a goal and dates |
| `WorkItem` | (not shown) | Anything that appears in My Work: task, follow-up, approval |
| `Overdue` | Overdue | Past its due date and not done |

## Sales

| Code name | Default label | Meaning |
| --- | --- | --- |
| `Lead` | Lead | A possible customer. Never "contact", "prospect" or "deal" in code |
| `Pipeline` | Pipeline | An ordered set of stages a lead moves through |
| `IntakeSource` | Lead connection | A web form or lead-ads connection that files leads by signing its requests. It acts as the person who connected it |
| `Stage` | Stage | One step in a pipeline |
| `FollowUp` | Follow-up | A dated next step on a lead. Every open lead has one |
| `Source` | Source | Where a lead came from: Meta form, website, CSV, manual |
| `Radar` | Radar | The list of leads and work going cold or overdue |
| `OptIn` | WhatsApp consent | Recorded permission to send a person WhatsApp messages |
| `Conversation` | Conversation | All the WhatsApp messages with one number, shared by the company and linked to a lead when the number matches one |
| `MessageTemplate` | Message template | A message Meta has approved, with numbered blanks, that the company may send to start a conversation |
| `ReplyWindow` | Free reply window | The 24 hours after a contact last messaged us, when a free-form reply is allowed |
| `Consent` | Consent | Recorded permission from a staff member for a named purpose, with the notice version shown, the server-recorded capture method and given/withdrawn times; separate from role access and never used for marketing |
| `MarketingPermission` | Marketing permission | Per-channel permission for a lead, customer or WhatsApp contact to receive marketing, with its basis and notice version |
| `MarketingSuppression` | Do not contact | Permanent per-company, per-channel record that an address or number must not be marketed to |
| `SoleTrader` | Sole trader | One person trading under a name; treated as an individual for marketing |
| `NoticeVersion` | Notice version | The published version of the privacy notice a person was shown, such as `2026-01-v1`; `unrecorded` marks a record created before it was captured |
| `RetentionRule` | Retention rule | One data type's retention period and switch; saving it never deletes anything |
| `RetentionPurge` | Review old records | A manual removal of eligible records after someone checks the cut-off, types the count and gives a reason |
| `InForce` | In force | The retention switch: the rule applies, but enforcement is a separate step |
| `RetentionRevision` | Retention change | An append-only record of one saved change to a rule, with its justification |
| `ProcessingActivity` | Processing activity | A company-level record of a purpose, lawful basis, data categories, recipients, transfers, retention criteria and safeguards |
| `ProcessingActivityRevision` | Processing activity revision | An append-only snapshot of a processing activity after a save |
| `BreachIncident` | Breach | A personal-data breach the company recorded: categories and aggregate counts, never individual identifiers |
| `BreachRevision` | Breach revision | An append-only snapshot of a breach record after a save |
| `DpiaRecord` | Impact assessment | A screening of one processing activity for high risk and, when required, its data protection impact assessment and decision |
| `DpiaRevision` | Impact assessment revision | An append-only snapshot of an impact assessment after a save |

## People and pay

| Code name | Default label | Meaning |
| --- | --- | --- |
| `Employee` | Staff profile | HR record for a Person: job, manager, country, dates, sealed identity numbers |
| `IdentityNumber` | ID number | A staff member's ID or national insurance number, sealed at field level and shown masked |
| `StaffDocument` | Staff document | A file such as a contract linked to a staff profile |
| `Attendance` | Attendance | Check-in and check-out records |
| `Leave` | Leave | Time off, requested and approved |
| `LeaveType` | Leave type | A kind of time off, such as Annual, paid or unpaid |
| `LeaveBalance` | Leave balance | A person's yearly allowance in whole days for one leave type |
| `Holiday` | Public holiday | A day that is not a working day in one country |
| `ApprovalLink` | Approval link | A single-use, expiring link that lets one named approver decide one leave request |
| `PayItem` | Pay item | One named salary formula, such as Base or Overtime |
| `PayrollRun` | Payroll | One month's pay calculation: draft, review, approved, locked |
| `Payslip` | Payslip | One person's result of a payroll run, with workings shown |
| `Salary` | Salary | A person's monthly pay and bank details, sealed at field level; only changed or revealed by an action |
| `RunInput` | Pay input | A whole number (hours, minor units) supplied for one person on one draft run for formulas to read |
| `Workings` | Workings | Every formula, the values it read and its result for one person in one calculation |
| `Preparer` | Preparer | Anyone who created, changed, calculated or submitted a run; may not approve it |
| `PayrollLock` | Locked | The final state of a run: nothing about it can change |
| `ProviderExport` | Provider file | The CSV a company's own payroll provider imports; Backbone files nothing with any authority |
| `Scorecard` | Scorecard | One person's work numbers: on-time tasks, overdue, hours, leads won |

## Money

| Code name | Default label | Meaning |
| --- | --- | --- |
| `Invoice` | Invoice | A bill sent to a customer |
| `Estimate` | Estimate | A priced offer that can become an invoice |
| `Payment` | Payment | Money received against an invoice |
| `Customer` | Customer | A person or company we bill |
| `CreditNote` | Credit note | A numbered record that reverses an issued invoice |
| `RecurringInvoice` | Recurring invoice | A template that makes a draft invoice each month, quarter or year |

## Automation

| Code name | Default label | Meaning |
| --- | --- | --- |
| `Rule` | Automation | WHEN (trigger) / IF (conditions) / THEN (actions) |
| `Run` | Run | One execution of a rule, with its result in plain words |
| `DeadLetter` | Failed run | A run that did not finish, kept in a list until someone looks at it |
| `RuleTemplate` | Starting rule | A ready-made rule the person fills in and saves |
| `Digest` | Summary | Counts of what happened in one finished day, week or month, built once per period and sent by email or WhatsApp. Numbers only, never names or message text |
| `DigestSchedule` | Summary schedule | One person's choice of how often (daily, weekly, monthly), by which channel and at what local time of day they get a summary |
| `Dashboard` | Reports | Today, this week and this month counted from the event log. The same screen for every role; the person's scope (own, team, all) decides whose events are counted |
