# M5 People and pay preparation audit

Reviewed 8632509 (`milestone/M8`, which contains M5) on 2026-12-23 against the M5 definition in [BUILD.md](../BUILD.md). Synthetic records only. Payroll scope is "calculate and export"; no tax filing exists or is claimed.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| A fixture month calculates to the expected totals to the penny | Pass | `crates/plugins/payroll/src/actions/tests.rs:483`. |
| A locked run cannot change | Pass | `actions/tests.rs:867` (every later mutation refused, in the actions and in the database). |
| The formula parser rejects anything outside its grammar | Pass | `crates/plugins/payroll/src/formula/tests.rs:89`; grammar in `formula.rs`. |
| Pay fields are unreadable in a raw database dump | Pass | `actions/tests.rs:170` seals every pay field and a raw read shows no plaintext; ciphertext is bound to table, column and row (`crates/core/src/fields.rs`). Row-level security on pay and staff tables (decision 0048) limits the app role to its own company. |
| Preparer cannot approve their own run | Pass | `actions/tests.rs:732`; the screen no longer offers Approve to the preparer (#407). |
| Single-use approval link | Pass | `crates/plugins/people/src/actions/approval/tests.rs:59` (stored only as a hash, used once), `:114` (two people racing decide exactly once), `:131` (expired, unknown and someone else's links all behave the same and stay unspent). The link is emailed through the shared outbox (decision 0045, #423) and opening the page never spends it. |
| Leave approvals, holidays by country, attendance | Pass | `people/src/actions/leave` tests (e.g. `leave/tests.rs:288`), `settings/tests.rs:109`. |
| Payslip preview PDF with workings, CSV export | Pass | `crates/plugins/payroll/src/queries/tests.rs:21` (PDF with workings); CSV cells are neutralised against spreadsheet formulas in `core::csv`. |

## Local follow-up since the audit

The missing-balance message landed in #428. Manual payroll retention is implemented locally under proposed decision 0049. No period was approved. Leave retention remains separate.

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| Low | Open | No written retention period for payroll and leave records. The owner should set one (a stop-list adjacent decision) before real data goes in. |
| Low | Open | Bank and ID fields are readable by the app at runtime by design; compromise of the app process plus `FIELD_KEY` exposes them. Keep `FIELD_KEY` out of backups of the database. |

Minor finding from the browser pass: a leave request in a year with no balance shows a misleading clash message (Low, open, reported to the M3 thread, which is fixing it).

## Verification and limits

No open critical or high findings. Gate on 8632509 passed with 876 tests, 0 failures, and role-grants (people and payroll sections, including the row-security checks). Browser pass: the M3 thread ran a real-browser pass on this head on 2026-12-23 (restricted app role, row-level security on, 390 px width, axe on 42 page views: 0 serious or critical, no permission errors in the app log, a real-Chromium form post to five plugin actions accepted). I did not rerun it; I rely on that thread's report. Email delivery could not be tested because it needs a real TLS mail relay. No statutory payroll was reviewed because none is built.
