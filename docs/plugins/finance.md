# finance

## Totals

`crates/plugins/finance/src/totals.rs` works out estimate and invoice totals (#179).

- Amounts are whole minor units in GBP or EUR. Quantities are thousandths of a unit. VAT rates are hundredths of a percent (20% is `2000`).
- Each line's net amount and its VAT are rounded half away from zero, and the totals are the sums of the rounded lines, so the printed lines always add up.
- Reverse charge charges no VAT on any line and sets a flag the invoice PDF must turn into its note (#183).
- Negative quantities or prices, a rate above 100%, more than 200 lines and overflow are refused.

Credit notes (#182) will need negative amounts; they will use their own record rather than negative lines here.
