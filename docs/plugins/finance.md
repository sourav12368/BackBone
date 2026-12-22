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
