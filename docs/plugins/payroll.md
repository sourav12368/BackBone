# payroll

## Review old records

[Decision 0049](../decisions/0049-finance-and-payroll-retention.md) remains proposed.
An administrator must explicitly save a period and put the rule in force at
`/admin/gdpr/retention`. Suggestions alone have no effect. Saving never removes records.

Open `/app/payroll/retention` with `admin.settings` at All scope.
Review the company cut-off and count. A preview writes nothing. To confirm permanent
removal, type the current count and give a reason of 3–500 characters without personal
details. A mismatch refuses the operation. Each confirmed run records the reason,
one audit entry and one `payroll.retention_purged` event.

Removing a locked run includes its lines, inputs and related export history.
The separate export operation removes export history. Normal edits to locked runs remain blocked.

## Formula language

Pay items are named formulas in a small language of their own (#171, #172). The code is `crates/plugins/payroll/src/formula.rs`.

- Numbers: `12`, `12.5`, `.5`, up to six decimals. They are fixed-point, so `0.1 + 0.2` is exactly `0.3`.
- Names: lowercase letters, digits and `_`, at most 40 characters, not starting with a digit. A name is a variable the pay run supplies.
- Operators: `+ - * /`, unary `-`, brackets, and the comparisons `< <= > >= == !=`, which give 1 or 0.
- Functions: `min(a, b, ...)`, `max(a, b, ...)`, `round(x, places)` with places a whole number 0 to 6, and `if(condition, a, b)`, which runs only the branch it takes.
- Nothing else parses: no strings, no `^` or `%`, no unknown functions, no comments. A formula is at most 500 characters and 32 levels deep.

Money enters as whole minor units (pence or cents). `round(x, 0)` brings a result back to whole units, rounding half away from zero. Division by zero and overflow are errors, never guesses.

Decision: comparisons are part of the grammar because `if` needs a condition. BUILD.md lists `if` without saying how conditions are written, so this is the smallest reading that works. It is easy to change before pay items exist.

## Tables

All tables are keyed by company; staff data stays in `people`. Migrations are `migrations/payroll/0001` to `0003`.

| Table | Holds |
| --- | --- |
| `payroll_pay_item` | A named formula: `name` (the variable later formulas read, never changes), label, `earning` or `deduction`, formula, `position` (run order), active |
| `payroll_salary` | One row per person. `salary_enc`, `bank_account_enc`, `bank_sort_code_enc` are sealed with core's field encryption, bound to table, column and row, so a raw dump holds ciphertext only |
| `payroll_run` | One run per company and month: `draft`, `review`, `approved`, `locked`; revision, stale flag, `preparers`, approver, locker, totals. A CHECK keeps the approver out of `preparers` |
| `payroll_run_input` | Whole-number inputs per run and person; change only while the run is a draft |
| `payroll_run_line` | One person's sealed workings per calculation revision; append only |
| `payroll_export` | A record of every provider export, next to its audit entry |

Database triggers in `0003` are the second line of defence: a locked run cannot be updated or deleted, only a draft run can be deleted, status moves only forward (`draft`/`review` back and forth, then `approved`, then `locked`), inputs and lines change only on a draft run, and lines are never edited or removed.

## Calculation

Items run in position order for each paid, active person. An item reads `salary`, a run input, or an item before it (checked when it is saved). Each result is rounded half away from zero to whole minor units before it is added, so totals are sums of whole units and exact to the penny. A missing input, formula error, negative result or negative net pay refuses the whole calculation. Negative inputs are allowed; a negative item result is not.

## Capabilities

| Capability | Allows |
| --- | --- |
| `payroll.view` | Read runs, pay items and payslips. All scope sees everything; own (or team) scope sees only approved or locked payslips in scope |
| `payroll.setup` | Save pay items, set salary and bank details, reveal a sealed detail |
| `payroll.run` | Create a run, set inputs, calculate, submit, export the provider CSV |
| `payroll.approve` | Send a run back, approve it, lock it. Approval is refused for anyone who prepared the run |

Every write needs scope `all`. Hiding a button is not the check; the actions are.

## Provider CSV

`payroll.export_csv` works only on a locked run. Columns, in order, one row per person, ordered by name: `employee_reference` (the person id), `employee_name`, `period` (`YYYY-MM`), `currency`, `gross`, `deductions`, `net` (decimal amounts such as `2717.33`), `bank_sort_code`, `bank_account`. Every cell is quoted, a quote is doubled, rows end in CRLF, and a text cell starting with `=`, `+`, `-`, `@`, tab or carriage return gets a leading `'` so a spreadsheet never runs it. Each export is an action: it writes an audit entry and a `payroll_export` record, because it opens the sealed bank details.

## No statutory filing

Backbone calculates and exports. It files no tax, pension, social-insurance or other statutory return, and the payslip PDF says it is a preview, not a statutory document. The format enum holds `provider_csv` only; a statutory module would be a later decision.

## Screens

`crates/plugins/payroll/src/screens.rs`, registered in `crates/app/src/plugins.rs` (screens, posted actions and file hooks). Every word is a `payroll-` key in `crates/web/locales/en-GB.ftl` (the `cap-payroll-*` labels are unchanged) and a test checks that every key the screens use exists and that none carries a vendor name. All pages are the shared blocks of decision 0039: plain forms without script, cards at 360 px. The server decides every button: a page offers the usual next step for the state and the caller's capability, and the action still refuses a wrong state, scope, company or a preparer approving their own run.

| Path under `/app/payroll/` | What it shows | Needs |
| --- | --- | --- |
| (home), `page/<n>` | Runs, 20 a page, with people and totals for all-scope viewers. Staff at own scope see only approved or locked runs that include them, with a link to their own payslip | `payroll.view` |
| `items`, `items/new`, `items/<id>` | Pay items in run order; add and change form (name fixed once saved, label, earning or deduction, formula, in use) with the rules of the language and the names a formula may use | `payroll.view` (all) to read, `payroll.setup` to change |
| `items/problem/<code>/<n>` | Why a pay item was not saved, in plain words, with the character position for a bad character or number. The form posts, the action answers `to:<page>` and the web layer redirects there (see below) | `payroll.setup` |
| `pay`, `pay/<person>` | Who has a salary and bank details saved (yes or no), and the entry form. Salary and bank boxes are masked (`FieldKind::Secret`, a password box that always starts empty); saved values are never shown back. An empty bank box keeps the saved one; the salary is typed again each time, in pounds or euros with up to two decimals, and stored as whole minor units | `payroll.setup` |
| `runs/new` | Month (starts with this month). After success the browser goes to the new run | `payroll.run` |
| `run/<id>` | State, preparers, approver, locker, whether the calculation is up to date, totals, per-person lines (each links to the payslip), inputs and the input form. Buttons: draft has Calculate (and Send for review once calculated and up to date); review has Approve and Send back; approved has Lock; locked has the provider CSV download | `payroll.view` (all); buttons by `payroll.run` and `payroll.approve` |
| `run/<id>/problem` | Plain-words reason a calculation was refused (a missing input, a formula error, a negative result). Nothing was changed | `payroll.view` (all) |
| `run/<id>/slip/<person>` | Payslip on screen: currency, salary, gross, deductions, net, and a Table of every item with its formula, what it read and its result. Staff see only their own and only once the run is approved | `payroll.view` |

### Downloads

If the private file cannot be unlinked, the download stops before writing payslip or bank data.

The web crate already serves `GET /app/{plugin}/download/{item}` through `register_files`, checking the session and that the plugin is switched on, and sending `attachment`, `nosniff`, `no-store` and a sandbox policy. Payroll uses that: `download/slip_<run>_<person>` runs `payslip_pdf` and `download/csv_<run>` runs the `payroll.export_csv` action, so a CSV download is audited and recorded in `payroll_export` like any export (a plain GET with that effect is acceptable because session cookies are `SameSite=Strict`, the same reasoning as the identity reveal page). The hook returns a `std::fs::File`, so the generated bytes are written to a private (mode 0600) file in the temporary folder that is unlinked at once. This needed no new core mechanism, so decision 0046 was not written. The web layer gained two small things for this: `text/csv` downloads are named `.csv`, and `FieldKind::Secret`. The CSV holds bank details, so for a hosted install the temporary folder should be on private storage (a memory-backed folder is fine); a streaming hook that needs no file would be a later core change.

### Plain-words errors

An action's answer to a posted screen form is normally ignored and the browser returns to the form's `back` page. An answer that starts with `to:` and names a page of the same plugin (the same safe characters as `back`) now sends the browser there. Payroll uses it to open the new run after `run_create`, and to explain a refused pay item or calculation. The explaining answer is only given after the same check the action makes, and nothing is written.

## Retention (proposal, owner to confirm periods)

Payroll keeps three kinds of record that outlive a pay run: the calculation lines with their workings (`payroll_run_line`, `payroll_run_input`), locked runs, and export records (`payroll_export`, with the audit entry). The sealed salary and bank columns are covered by person erasure like any other personal data.

- Run lines, inputs and export records are kept for the period the client's accountant or law requires for pay records, then erased together with the run's payslip workings. The period is the client's choice and is not set by this software; the processing register holds a placeholder that is not in force until the owner reviews it.
- Rows of a locked run are never edited or deleted before that period ends (the lock triggers refuse it); expiry is an audited erasure action, not a database delete by hand.
- Saving a retention rule does not delete anything (docs/SECURITY.md). Manual retention erasure for `payroll_runs` and `payroll_exports` is built under proposed [decision 0049](../decisions/0049-finance-and-payroll-retention.md) (`payroll.retention_purge` and `/app/payroll/retention`); both rules stay out of force until the owner saves a period. No scheduled enforcement exists.
- Audit entries hold opaque ids only and stay.
