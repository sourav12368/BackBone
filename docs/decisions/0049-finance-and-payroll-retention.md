# 0049: Retention of finance and payroll records, erased by hand

- Status: Proposed
- Date: 2026-12-23
- Decided by: Claude (proposal; the owner has not chosen any period)

## Context

Issue #373 asks for the retention of finance personal data to be written down and built. Payroll has the same need for locked runs and exports. Decision 0026 made the retention set a closed list in core, so adding record types is a core change. The owner has said that old lead data is deleted manually and never on a timer; that answer was about leads only and is not taken to cover finance or payroll, but a manual button is the safest way to start, so this proposal uses it.

Nobody has chosen a period. Tax law fixes a minimum for invoices and pay records, and that minimum depends on the country and on the company's accountant.

## Decision

1. **Six new record types** in the closed set, each seeded out of force at the longest period (36500 days), exactly like every other seeded rule: `finance_invoices` (issued invoices and credit records), `finance_email_addresses` (addresses invoice emails went to), `finance_unused_customers` (customers with no issued invoice), `finance_drafts` (draft invoices and estimates), `payroll_runs` (locked runs with their lines and inputs) and `payroll_exports` (export records). The sealed salary and bank columns are not a type: person erasure already covers them.
2. **The period is a setting nobody has made.** Until someone with admin settings saves a period and puts the rule in force, `retention::in_force_days` refuses with `Conflict` and nothing can be erased. Saving a period never deletes anything (decision 0026).
3. **Suggestions, not defaults.** The retention page shows a suggested period next to each of these types, from `DataType::suggested_days`: six years (2192 days) for invoices, invoice email addresses and payroll runs, two years for customers with no invoices and for drafts, one year for payroll exports. They are suggestions for the owner or their accountant to confirm. They are never saved, applied or used as a fallback.
4. **Erasure is a manual, audited button, never a timer.** Each plugin offers one action per area (`finance.retention_purge`, `payroll.retention_purge`). It takes the record type, a reason of 3 to 500 characters, and a count. Without a count it is a **preview**: it removes nothing and returns how many records are older than the saved period and the cut-off date. With a count it must equal the current number, typed by the person after seeing the preview, or it is refused as `Confirmation` and nothing changes. It checks the rule is in force through `retention::in_force_days`, runs under the caller's own access and company, writes one audit entry and one event, and records the reason. No scheduled or system action calls it.
5. **What is erased is only what the type names.** For invoices that means issued invoices and credit records whose issue date is older than the period, with their lines and emails; payments are removed with their invoice. Personal data on customers is still erased on request (`finance.customer_erase`) whatever the periods say.
6. **Legal-obligation flag.** These rules do not set the `legal_obligation` flag. Whether a rule should stop person erasure while in force is the owner's decision when the period is saved.

## Consequences

- Until the owner saves a period nothing changes anywhere: the six rules are out of force.
- Deleting invoices after the period is irreversible; the preview, typed count, reason and audit entry are the safeguards. A backup restores them only within the backup's own retention.
- A timer can be added later by its own decision if the owner asks for one.
