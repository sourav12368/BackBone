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

## Invoice PDF and email (#183, #184)

- `pdf::render_invoice(&InvoiceDoc, &Brand)` draws an issued invoice or credit note in memory with `krilla` and the embedded fonts (no markup, no file or network access). It holds the brand name, invoice number, issue and due dates, the frozen `bill_to` block, a line table (description, quantity, unit price, VAT %, net), and net, VAT and gross totals in the invoice currency (`£` or `€`, two decimals). Credit records are titled "Credit note". Long invoices run onto more pages with the column headings repeated; output is capped at 200 pages and 8 MiB. All wording is in `pdf::Labels`.
- Brand name and accent colour come from the brand kit plus the company's overrides (`queries::brand_for`); no company, vendor or colour is written in this plugin.
- A reverse charge invoice prints "Reverse charge: the customer accounts for VAT." and shows 0% VAT on every line.
- `queries::invoice_pdf(ctx, invoice_id, kit)` needs `finance.view`. Another company's invoice is not found, one outside the caller's scope is denied, and a draft gives a conflict.
- `finance.invoice_send` (capability `finance.edit`, event `invoice.sent`) queues an email for an issued invoice. The address is the one typed, else the customer's; a missing or malformed address, or a draft, is refused with no writes. The row goes in `finance_invoice_email` as `queued`.
- `mail::deliver_queued(pool, transport, from, kit)` is the delivery job. It claims queued rows with `FOR UPDATE SKIP LOCKED`, renders the PDF, sends one message with the PDF attached (`application/pdf`) and marks the row `sent` or `failed` with the attempt counted and a short `error_code`. Failed rows are kept and not retried by the job. The address and message are never logged.
- Tests use lettre's stub transport as the local sink; no mail leaves the machine. Wiring the job into the worker is a separate change.
- The delivery job writes `finance_invoice_email` status columns directly (like the worker's other deliveries); the app role may only update `status`, `attempts`, `sent_at`, `error_code` and `message_id` (`deploy/init-app.sh`).
