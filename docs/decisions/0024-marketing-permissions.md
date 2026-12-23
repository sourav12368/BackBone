# 0024: Marketing permission for leads and WhatsApp contacts is separate from staff consent

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner direction (review notes)
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

The staff `consent` table records a person's permission for a named purpose, such as sharing data with a payroll provider. It is `person`-scoped: `person_id` references `person`, and one active row per person and purpose is enforced by a unique index.

Leads, customers and WhatsApp contacts are not `person` rows. They do not sign in, they have no role, and they never become staff records unless someone hires them. Reusing the staff table for them would mean inventing person rows for strangers, mixing two different legal bases in one table, and making "who may use this install" and "who agreed to hear from us" impossible to reason about separately.

Marketing to individuals is also not the same legal question. In the UK, PECR governs electronic marketing on top of UK GDPR; in the EU, the ePrivacy Directive does; in India, the DPDP Act applies. Rules differ by channel, by who the recipient is (individual, sole trader, corporate subscriber), and by whether they are already a customer.

The owner has decided to write the model and the schema now and to build the sending code in M4 (Leads) and M7 (WhatsApp), so both milestones build on one model instead of two.

## Decision

1. **A separate model.** `marketing_permission` and `marketing_suppression` hold marketing permission for leads, customers and WhatsApp contacts. The staff `consent` table is never used for them, and a marketing permission is never read as staff consent.
2. **Channel is part of the permission.** A permission is granted per channel: `email`, `sms`, `whatsapp` or `phone`. Consent for email does not permit a WhatsApp message. `phone` means live or recorded calls.
3. **Basis is declared, not inferred.** One of:
   - `consent`: the recipient agreed, with a recorded source and notice version;
   - `soft_opt_in`: the recipient is an existing customer, the channel is in the same context as the sale, an unsubscribe was offered at collection and in every message, and the recipient is an individual or a sole trader;
   - `legitimate_interests`: only for corporate subscribers, where PECR's individual rules do not apply, and only with a recorded assessment.
4. **Sole traders are individuals for marketing.** A sole trader is one person trading under a name, so PECR's individual rules apply and soft opt-in is allowed only under the conditions above. A corporate subscriber (a limited company, partnership or public body) is outside those rules, but a named person's business email at a corporate subscriber still needs a lawful basis under UK GDPR; the model records the entity kind so the sending code can choose.
5. **Soft opt-in is bounded.** The database check permits `soft_opt_in` only when `contact_kind = 'customer'` and `entity_kind` is `individual` or `sole_trader`. A lead can never be soft opted in, and a corporate subscriber can never be.
6. **Suppression is permanent and global per company.** Withdrawal, a complaint, a hard bounce or a manual decision writes a row to `marketing_suppression` keyed by company, channel and identifier hash. The row is never deleted or updated, and every send checks it before sending. Suppression beats permission: a new permission for a suppressed identifier does not permit a send until an owner explicitly removes the suppression, which is itself audited.
7. **Withdrawal writes both.** Withdrawing a permission stamps `withdrawn_at` on the permission row and inserts a suppression row in the same transaction, so a later import cannot resurrect the address.
8. **Identifiers are not stored in clear.** Each row stores `identifier_hash` (HMAC-SHA256 with the install field key, over the normalised address or number) and `identifier_enc` (ciphertext of the value, for the screen that shows what the recipient agreed with). Matching and suppression checks use the hash only, so a suppression check never decrypts and the suppression list cannot be enumerated.
9. **No code until it is built.** These tables are created empty, documented, and granted to no application role. M4 adds the actions, screens and grants; M7 adds WhatsApp sending. Until then the tables are inert and this record is the specification.

## Consequences

- Two permission tables, with different rules and different readers, but no shared rows and no ambiguous queries.
- A lead that becomes a customer and then a staff member keeps its marketing history; staff consent starts fresh, and neither is silently copied into the other.
- An export or erasure request for a lead is about the marketing tables, not the person tables; M4 must implement that path rather than reuse `core.person_erase`.
- Soft opt-in is a narrow, auditable exception; a marketing send must record which basis it used so a complaint can be answered.
- The sending code in M7 refuses to send without a live permission and a clean suppression check; that refusal is a business outcome, not an error to retry.
- Field encryption keys become load-bearing for marketing identifiers. Losing the key makes matching impossible; the key is backed up under the same policy as payroll identifiers.
