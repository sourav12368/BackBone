# payroll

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
