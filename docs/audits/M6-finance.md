# M6 Finance audit

Reviewed 8632509 (`milestone/M8`, which contains M6) on 2026-12-23 against the M6 definition in [BUILD.md](../BUILD.md). Synthetic records only. Email goes through a stub transport in tests; no real relay was used.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| An estimate converts to an invoice | Pass | `crates/plugins/finance/src/actions/tests.rs:149` (GBP and EUR estimates, per-line VAT, convert to a draft). |
| Totals and VAT round correctly per line in GBP and EUR | Pass | Same test; reverse charge gives no VAT at `actions/tests.rs:226`. |
| An invoice number is never reused | Pass | `actions/tests.rs:276` (in order, second issue refused), `:312` (a refused issue uses no number), `:330` (concurrent issues never share one). |
| An issued invoice cannot be edited, only credited | Pass | `actions/tests.rs:379` (by action and by SQL). |
| PDF with the client brand, email sending | Pass | `crates/plugins/finance/src/mail/tests.rs:175` (one message with the PDF, a second run sends nothing), `:239` (PDFs refused for drafts, other companies and other scopes). |
| Recurring invoices and overdue status | Pass | `actions/recurring/tests.rs:374`; unattended runs and the overdue announcement are system actions with their own tests in `actions/system_tests.rs` (#421). |

## Privacy

Customer erasure on request keeps issued invoices and credit records (tax law) and clears the customer's own details, recipients and waiting emails (#424, migration 0007); customer data export exists. The grant added there (`UPDATE` on `finance_invoice_email.to_address`) is covered by `scripts/check-role-grants.sh`.

## Local follow-up since the audit

The send screen describes a queued message. Manual retention is implemented locally in `finance/src/actions/retention.rs` and migration 0008. #373 stays open for the owner's policy and review. The batch invoice event awaits a decision.

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| Medium | Open | No owner-set retention period for kept invoices (issue 373). The code keeps them forever; the owner should state the period (tax rules usually give a minimum, not a maximum). |
| Low | Open | The recurring run emits one `invoice.generated` event for the first invoice it makes in a batch, so an automation rule on that event fires once per run, not once per invoice. Decide whether that is wanted. |

Minor finding from the browser pass: the "email sent" page says the email is on its way even when mail is disabled and the message stays queued (Low, open, being fixed).

## Verification and limits

No open critical or high findings. Gate on 8632509 passed with 876 tests, 0 failures and role-grants (finance section). Browser pass: the M3 thread ran a real-browser pass on this head on 2026-12-23 (restricted app role, row-level security on, 390 px width, axe on 42 page views: 0 serious or critical, no permission errors in the app log, a real-Chromium form post to five plugin actions accepted). I did not rerun it; I rely on that thread's report. Email delivery could not be tested because it needs a real TLS mail relay. No real email relay or PDF viewer check beyond the tests.
