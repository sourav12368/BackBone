# finance

## Totals

`crates/plugins/finance/src/totals.rs` works out estimate and invoice totals (#179).

- Amounts are whole minor units in GBP or EUR. Quantities are thousandths of a unit. VAT rates are hundredths of a percent (20% is `2000`).
- Each line's net amount and its VAT are rounded half away from zero, and the totals are the sums of the rounded lines, so the printed lines always add up.
- Reverse charge charges no VAT on any line and sets a flag the invoice PDF must turn into its note (#183).
- Negative quantities or prices, a rate above 100%, more than 200 lines and overflow are refused.

Credit notes (#182) will need negative amounts; they will use their own record rather than negative lines here.

## Records and rules (#178, #180-#182)

- Tables are in `migrations/finance`. A customer, estimate and invoice each belong to the person who created them; `own`, `team` and `all` scope decide who else may change them, and every action also checks the company.
- A customer flagged *reverse charge* makes every estimate and invoice for them VAT-free.
- `estimate_convert` copies the lines and totals into a draft invoice once. The estimate is then closed.
- A draft invoice can be edited. `invoice_issue` takes the next number for the company (`INV-000001`; credit records use `CN-000001`) from a counter row that is locked until the transaction ends, so numbers are never shared. A refused issue rolls back and uses no number. A unique index on (company, number) backs this up.
- An issued invoice is final. The action refuses edits, and database triggers refuse any update, delete or new line even around the action layer. The only way to reverse one is `invoice_credit`, which writes a numbered credit record with negative amounts, once per invoice.
- The customer's name, address and VAT number are copied onto the invoice when it is issued, so a later customer edit does not change a bill.
- Queries here use `sqlx::query` at run time, so this plugin adds nothing to `.sqlx/`.

## Recurring invoices

A recurring template (`finance_recurring` and `finance_recurring_line`) says what to bill a customer, in GBP or EUR, `monthly`, `quarterly` or `yearly`. Lines store only quantity, unit price, VAT rate and description; net and VAT are worked out at generation with `actions::compute`, so a template never holds stale totals.

- `finance.recurring_save` (capability `finance.edit`) creates or replaces a template. Scope follows the customer's owner, as for estimates. The day of `next_run_on` becomes the anchor day. `ends_on` may not be before `next_run_on`; `due_in_days` is 0 to 120. Event `recurring.saved`.
- `finance.recurring_run` (capability `finance.edit`, input `{}` or `{"on": "YYYY-MM-DD"}`, default today in the company timezone) creates one draft invoice for each period that is due on or before the run date, for every active template in the caller's company whose owner the caller's scope covers. It returns the number of invoices created. Event `invoice.generated` (subject: the first invoice created) is written only when something was created; the action framework still writes its one audit entry for the run.
- Each draft has `recurring_id`, `period_on` (the template's period date), the template's note, the lines, and totals using the customer's current `reverse_charge` flag, so a reverse-charge customer or an EUR template with no VAT charged gets VAT 0 when the customer says so. `due_on` is pre-filled as the period date plus `due_in_days`; issuing is a separate human action and sets its own due date.
- Stepping keeps the anchor day and clamps to the end of shorter months, always counted from the template's current date: 31 Jan goes to 28 Feb, then 31 Mar. A period is never skipped or doubled.
- Catch-up: missed periods are each generated, at most 12 per template per run; the next run continues. A template whose next period passes `ends_on` is deactivated. A paused template (`active = false`) is ignored.
- Idempotent: templates are locked `FOR UPDATE SKIP LOCKED`, so two runs at once split the work and never wait on each other, and the unique index `finance_invoice_period` on `(recurring_id, period_on)` with `ON CONFLICT DO NOTHING` guarantees one invoice per period even if a template is rewound.
- Migration `0003_recurring.sql` also adds the missing foreign key from `finance_invoice.recurring_id` to `finance_recurring`.
