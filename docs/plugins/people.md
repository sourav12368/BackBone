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

`people.leave_decide` needs `people.approve` over the requester, never over oneself. `0004_approval_link.sql` stores `people_approval_link` with the SHA-256 of a random 32-byte token, one named approver, an expiry and `used_at`. Using a link needs the approver to be signed in and to hold authority right now; the token is spent by one conditional `UPDATE ... RETURNING` inside the decision's transaction, so a refused decision leaves it unspent. Delivering the link (email) is not part of this plugin yet.
