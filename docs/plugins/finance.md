# finance

## Review old records

[Decision 0049](../decisions/0049-finance-and-payroll-retention.md) remains proposed.
An administrator must explicitly save a period and put the rule in force at
`/admin/gdpr/retention`. Suggestions alone have no effect. Saving never removes records.

Open `/app/finance/retention` with `finance.edit` at All scope.
Review the company cut-off and count. A preview writes nothing. To confirm permanent
removal, type the current count and give a reason of 3–500 characters without personal
details. A mismatch refuses the operation. Each confirmed run records the reason,
one audit entry and one `finance.retention_purged` event.

Issued invoices and credit notes count separately. A newer credit protects its original.
Removing an invoice includes its lines, payments, reminders, overdue markers and email
history. The separate address operation clears only non-queued recipients. A customer
must have no invoice, estimate or recurring template. Drafts include invoices and estimates.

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

## Invoice PDF and email (#183, #184)

An invoice download writes the PDF only after unlinking its private temporary file. An unlink failure stops the download before any invoice data is written.

- `pdf::render_invoice(&InvoiceDoc, &Brand)` draws an issued invoice or credit note in memory with `krilla` and the embedded fonts (no markup, no file or network access). It holds the brand name, invoice number, issue and due dates, the frozen `bill_to` block, a line table (description, quantity, unit price, VAT %, net), and net, VAT and gross totals in the invoice currency (`£` or `€`, two decimals). Credit records are titled "Credit note". Long invoices run onto more pages with the column headings repeated; output is capped at 200 pages and 8 MiB. All wording is in `pdf::Labels`.
- Brand name and accent colour come from the brand kit plus the company's overrides (`queries::brand_for`); no company, vendor or colour is written in this plugin.
- A reverse charge invoice prints "Reverse charge: the customer accounts for VAT." and shows 0% VAT on every line.
- `queries::invoice_pdf(ctx, invoice_id, kit)` needs `finance.view`. Another company's invoice is not found, one outside the caller's scope is denied, and a draft gives a conflict.
- `finance.invoice_send` (capability `finance.edit`, event `invoice.sent`) queues an email for an issued invoice. The address is the one typed, else the customer's; a missing or malformed address, or a draft, is refused with no writes. The row goes in `finance_invoice_email` as `queued`.
- `mail::deliver_queued(pool, transport, from, kit)` is the delivery job. It claims queued rows with `FOR UPDATE SKIP LOCKED`, renders the PDF, sends one message with the PDF attached (`application/pdf`) and marks the row `sent` or `failed` with the attempt counted and a short `error_code`. Failed rows are kept and not retried by the job. The address and message are never logged.
- Tests use lettre's stub transport as the local sink; no mail leaves the machine. Wiring the job into the worker is a separate change.
- The delivery job writes `finance_invoice_email` status columns directly (like the worker's other deliveries); the app role may only update `status`, `attempts`, `sent_at`, `error_code` and `message_id` (`deploy/init-app.sh`).
## Recurring invoices

A recurring template (`finance_recurring` and `finance_recurring_line`) says what to bill a customer, in GBP or EUR, `monthly`, `quarterly` or `yearly`. Lines store only quantity, unit price, VAT rate and description; net and VAT are worked out at generation with `actions::compute`, so a template never holds stale totals.

- `finance.recurring_save` (capability `finance.edit`) creates or replaces a template. Scope follows the customer's owner, as for estimates. The day of `next_run_on` becomes the anchor day. `ends_on` may not be before `next_run_on`; `due_in_days` is 0 to 120. Event `recurring.saved`.
- `finance.recurring_run` (capability `finance.edit`, input `{}` or `{"on": "YYYY-MM-DD"}`, default today in the company timezone) creates one draft invoice for each period that is due on or before the run date, for every active template in the caller's company whose owner the caller's scope covers. It returns the number of invoices created. Event `invoice.generated` (subject: the first invoice created) is written only when something was created; the action framework still writes its one audit entry for the run.
- Each draft has `recurring_id`, `period_on` (the template's period date), the template's note, the lines, and totals using the customer's current `reverse_charge` flag, so a reverse-charge customer or an EUR template with no VAT charged gets VAT 0 when the customer says so. `due_on` is pre-filled as the period date plus `due_in_days`; issuing is a separate human action and sets its own due date.
- Stepping keeps the anchor day and clamps to the end of shorter months, always counted from the template's current date: 31 Jan goes to 28 Feb, then 31 Mar. A period is never skipped or doubled.
- Catch-up: missed periods are each generated, at most 12 per template per run; the next run continues. A template whose next period passes `ends_on` is deactivated. A paused template (`active = false`) is ignored.
- Idempotent: templates are locked `FOR UPDATE SKIP LOCKED`, so two runs at once split the work and never wait on each other, and the unique index `finance_invoice_period` on `(recurring_id, period_on)` with `ON CONFLICT DO NOTHING` guarantees one invoice per period even if a template is rewound.
- Migration `0003_recurring.sql` also adds the missing foreign key from `finance_invoice.recurring_id` to `finance_recurring`.
## Payments and overdue balances (#186)

- `finance.payment_record` (needs `finance.edit`) records money received against an issued invoice: a date not after today in the company's timezone, an amount above zero, a method (up to 40 plain characters) and a reference (up to 100, may be empty). It locks the invoice row, so two payments at once are applied one after the other and together can never exceed the balance. Drafts, credit records and invoices that already have a credit record are refused (`Conflict`); an amount above the remaining balance is refused (`Invalid`). It emits `payment.received` with the payment as subject.
- Balance and status are never stored. Balance is the gross total minus the payments. Status is derived: `draft`; `credited` (a credit record exists); `paid` (balance 0); `overdue` (issued, balance above 0, due before today in the company timezone, so due today is not overdue); otherwise `unpaid`. A credit record lists with status `credit` and balance 0.
- `queries::list_invoices` (filter by status and customer, at most 200) and `queries::get_balance` need `finance.view` and filter by the invoice owner in SQL: `own` is the caller's invoices, `team` adds team mates', `all` is the whole company. Another company's invoices never appear; an invoice outside the caller's scope reads as not found.
- `finance.overdue_mark` (needs `finance.edit`) emits `invoice.overdue` once for each newly overdue invoice in the caller's scope. `finance_invoice_overdue` (migration `0004_payments.sql`) remembers which were announced, so repeat runs emit nothing new. It returns how many it announced.

## Screens and jobs

- `screens::screen` gives `/app/finance` (invoices with total, owing and status, filtered by `invoices/<unpaid|overdue|paid|draft>`) and `/app/finance/customers`. They use the same scoped queries as the rest.
- The app runs `mail::deliver_queued` every 30 seconds when `SMTP_RELAY` and `SMTP_FROM` are set. Without them queued rows wait.
- `recurring_run` and `overdue_mark` run unattended every ten minutes in the app, as the system actions `finance.recurring_run_due` and `finance.overdue_mark_due` (decision 0046, closed list in core). They work across every company, take each row's company from the row, take "today" from the company's own timezone, and record what they make against the template's or invoice's owner. Both are safe to repeat and refuse when the plugin is off. The manual buttons stay for people with `finance.edit`.

## Personal data and retention

Customer names, emails and addresses, the `bill_to` copy on invoices and the addresses in `finance_invoice_email` are personal data when the customer is a person.

**Kept for tax law (legal obligation).** Issued invoices and credit records, with their numbers, amounts and the `bill_to` copy taken when they were issued, cannot be erased on request. Manual retention clean-up after an owner-saved, in-force period is built under proposed [decision 0049](../decisions/0049-finance-and-payroll-retention.md) (`finance.retention_purge` and `/app/finance/retention`); periods stay unset and out of force until the owner saves them (issue #373).

**Erased on request.** `finance.customer_erase` (capability `finance.edit`, scope over the customer's owner; input `{customer, confirm_name}` where `confirm_name` is the customer's current name typed again) clears the customer's name (to "Erased customer" and a piece of the id), email, address and VAT number, sets `erased_at`, pauses the customer's recurring templates, fails any email still waiting (`finance.erased`), and replaces every address on that customer's invoice emails with `erased@erased.invalid`. It returns how many issued invoices were kept and how many addresses were cleared, writes the event `customer.erased` and one audit entry, and repeating it changes nothing. An erased customer cannot be edited, given new estimates or recurring templates, or have a draft issued. Draft invoices and estimates are kept; their free-text notes are not scanned, so a note that names a person must be edited by hand. The customer page has the button, behind a typed confirmation.

**Seeing the data.** `queries::customer_export` returns everything held about one customer as JSON (the record, estimates, invoices with bill-to copy, and email addresses), in one authorized, company-scoped transaction with a 10,000-row cap per section (`action.too_large` if exceeded), for a request to see their data. The caller must be able to see the customer and every estimate and invoice, including the parent invoice of each email. If any owner is outside the caller’s scope, the whole request returns `NotFound`. All sections use one database snapshot.

**Still waiting on the owner.** Confirming retention periods for `finance_invoices`, `finance_email_addresses`, `finance_unused_customers` and `finance_drafts`, accepting or rejecting ADR 0049, and deciding whether any scheduled clean-up should ever exist. See issue #373.

## Numbering safety

The app role cannot write `finance_number_counter`. `finance_next_number(company, kind)` (a `SECURITY DEFINER` function, migration 0005) is the only way to take a number and only moves the counter forward by one.

## Wording

Everything printed on the PDF and written in the email comes from the brand kit's dictionary (`finance-pdf-*`, `finance-email-*` in `en-GB.ftl`).

## Forms

`screens::act` turns posted forms into the plugin's own actions (so permission, scope, audit and events are the action's): customer and estimate (new or edited, up to six lines), draft invoice edits, recurring template (new or edited, up to six lines), convert, issue (with a due date), credit, email, record payment, the overdue check and the recurring run. Money and quantities are typed as decimals (`12.50`, `2.5`) and parsed exactly, with no floating point. Issued invoices cannot be edited, only credited. Lines are six fixed slots, plugin-local; empty slots are skipped and half-filled ones are refused. The invoice page links to the PDF download. Recurring templates live at `/app/finance/recurring`.

## Calls for rule steps

Under decision 0041 Finance offers two calls to the `automation` plugin. They run inside the caller's transaction under the rule creator's own access and company.

- `finance.invoice_summary` ({invoice}): read only, needs `finance.view`. Returns number, status (draft, credit, credited, paid, overdue, unpaid), owing, due date and customer name.
- `finance.reminder_queue` ({invoice, key}): needs `finance.edit` with scope over the invoice. Queues a payment reminder email for an issued, unpaid, overdue invoice. One reminder per invoice per 7 days and at most 3 in all, counted in `finance_reminder`; the answer `queued: false` with a reason (`not_overdue`, `too_soon`, `cap_reached`) is normal and does not fail the rule. A draft, paid, credited or credit record, or a customer with no email, is refused. A repeat of the same key returns the first answer. The reminder says what is owing when it is sent, and is dropped if the invoice was paid in between. The call writes the event `invoice.reminder_queued`, which the calling action records.
