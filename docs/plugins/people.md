# People plugin

Staff profiles, documents, attendance, leave and approvals (milestone M5, issues #164 to #169). Pay preparation is the `payroll` plugin. All names, numbers and dates in tests are invented.

Capabilities (scope own, team or all): `people.view` reads profiles and downloads documents, `people.edit` changes profiles, documents and balances, `people.identity` sets and reveals identity numbers, `people.attend` checks in and out, `people.leave` requests leave, `people.approve` decides requests, `people.configure` (scope all) manages leave types and holidays. Identity is a separate capability so a manager can run a team without seeing anyone's numbers.

## Profiles and identity fields (#164)

`people_employee` (migration `0001_employee.sql`): one row per person, with job title, optional manager, optional country (falls back to the company's) and start and end dates. `id_number_enc` and `national_insurance_enc` hold `backbone_core::fields` ciphertext bound to table, column and employee row, so a raw dump has no plaintext and a value copied to another row fails to open. Reads return only a masked value (last two characters) to holders of `people.identity` in scope. `people.identity_reveal` is an action so each reveal is audited. Values are never written to events or audit entries and the input types redact them from `Debug`.

## Documents (#165)

`people_document` (`0005_document.sql`) links core `file_object` rows (quota and quarantine from #355) to a profile, the same way `projects_attachment` does for tasks. Outside scope, other companies, unready files and unlinked documents are all `NotFound`. The web layer's staging, scan and move steps are not part of this plugin; the actions only reserve, authorise a download and unlink.

## Attendance (#166)

`people_attendance` (`0002_attendance.sql`): a partial unique index allows one open row per person, and the action locks the person row first, so a duplicate check-in is a conflict even when two arrive together. The calendar day is the company's local day at check-in. Needs a current staff profile.

## Leave types, holidays, balances, requests (#167, #168)

`0003_leave.sql`. Leave is counted in whole working days: Monday to Friday, excluding holidays of the person's country (profile, else company). Half days and a per-company working week are not modelled yet. A request lies within one calendar year, needs a balance row for that year, and pending plus approved days may not exceed the allowance. Overlapping pending or approved requests are refused. The person row lock serialises one person's requests.

## Decisions and approval links (#169)

`people.leave_decide` needs `people.approve` over the requester, never over oneself. `0004_approval_link.sql` stores `people_approval_link` with the SHA-256 of a random 32-byte token, one named approver, an expiry and `used_at`. Using a link needs the approver to be signed in and to hold authority right now; the token is spent by one conditional `UPDATE ... RETURNING` inside the decision's transaction, so a refused decision leaves it unspent. Issuing a link also queues one email to the named approver through `core::actions::outbox::queue` inside the same transaction, with the path `/app/people/approve/<token>` (the token is 64 lower-case hex digits, which the queue's path check accepts); an approver with no address, or any refusal, rolls back the link and the message together, and nothing readable (address, token, name) reaches events, audit or logs ([decision 0045](../decisions/0045-approval-link-delivery.md)). The token is never shown on screen: the screen action discards it. The approver opens the emailed link signed in, sees who asked and which dates and leave type (a read that never spends the link; unknown, expired, used, someone else's links and requests outside scope all give the same not-found page), and presses Approve or Decline, which runs `people.approval_link_use` and returns to the pending list. Approvers can still decide from the pending list without a link.

## Screens (#164 to #169)

`crates/plugins/people/src/screens.rs`, registered in `crates/app/src/plugins.rs` (screens, posted actions and file hooks). Every word is a `people-` key in `crates/web/locales/en-GB.ftl`; a test checks that every key the screens use exists. All pages are the shared blocks of decision 0039, so they work as plain forms without script and as cards at 360 px.

| Path under `/app/people/` | What it shows | Needs |
| --- | --- | --- |
| (home) | Links to the pages the caller holds a capability for | any |
| `staff`, `staff/new`, `staff/<person>`, `staff/<person>/edit` | Staff list (scope applied), add, profile and change forms. The profile shows masked ID numbers only to `people.identity` holders, with a link to the full number | `people.view`, `people.edit` |
| `staff/<person>/reveal/<id_number or national_insurance>` | Runs `people.identity_reveal` (audited) and shows the number. It is a page, not a form, because a plain form cannot show a result (decision 0045); cookies are `SameSite=Strict` and pages are never cached | `people.identity` |
| `staff/<person>/attendance[/n]`, `attendance[/n]` | Recent attendance, 20 a page; own page has the check-in or check-out button | `people.attend` (own), `people.view` (others) |
| `leave[/n]` | Own balance, request form, own requests (paged) | `people.leave` |
| `approve/<token>` | The emailed link: who asked, leave type and dates, with Approve and Decline. Reading never spends the link | `people.approve`, and being the named approver |
| `leave/approvals/sent` | Plain confirmation that the email was queued; never shows the link | none beyond sign-in |
| `leave/approvals[/n]` | Pending requests inside the caller's `people.approve` scope, never their own, each with Approve and Decline, and "Ask a named approver by email" (a choice among active people with an address who hold `people.approve` over the requester, and hours valid, 48 by default) | `people.approve` |
| `leave/settings[/n]`, `leave/settings/type/<id or new>`, `leave/settings/holiday/<id>` | Leave types and public holidays (paged) | `people.configure` |

Staff documents are on the profile as a Files block: the upload form posts to `/app/people/upload` and goes through `reserve`, `stage`, scan and move, then `publish`, the same steps as project attachments; any failure runs `abandon`, which returns the quota. Downloads call `people.document_download` (scope checked, audited). Uploaded documents get the kind "other"; the Files block has no kind choice yet. The Files block's words (add a file, size hint) are the shared `projects-files-*` labels.
