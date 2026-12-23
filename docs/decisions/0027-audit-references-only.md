# 0027: The audit log stores references, never personal values

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner direction (review notes)
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

The audit log is the company's accountability evidence: who did what, to which record, when. It is append-only and outlives most other rows, so anything written there is effectively permanent.

That makes it a tempting place to store a "before and after" snapshot for debugging, or a free-text reason for an action. It is also the worst place to keep personal data: it cannot be corrected, erased or expired without breaking the log, and GDPR (Article 5(1)(c), storage limitation) applies to it like any other processing.

Free text is the dangerous case. A reason, an error message or a note usually contains a name, an email address or another identifier, and nobody classifies it as personal data when they write it.

## Decision

1. An audit row stores **references only**: the actor, the action, the subject record id, and the time. It names no field values.
2. **Free-text fields count as personal data by default.** A reason, error, note, comment or message is personal data unless a decision says otherwise. Free text is never written to the audit log.
3. `audit_entry.before` and `audit_entry.after` are reserved and unused. A before/after history, if a feature needs one, is a separate table with its own retention and erasure rules, not the audit log.
4. Enforcement is in two layers. In code, `core::audit::FieldClassification` marks record identifiers as references, and [`Metadata`](../../crates/core/src/audit.rs) can only be built from identifiers, so the writer has no way to accept a `String`. In the database, the application role may insert only the reference columns; it cannot write `before`/`after`, update or delete audit rows.
5. Erasure does not rewrite history. Because the log never holds personal values, removing a person's data does not require changing audit rows; only the opaque person UUID remains as a reference.

## Consequences

- Debugging cannot rely on audit before/after values; events and the feature's own tables carry that detail.
- A feature that genuinely needs an audit reason must store it in its own table with its own rules, and reference it from the audit row.
- Adding a new column that holds values rather than references needs a new decision record and a change to the column-level grants.
- `before`/`after` are removed in a later release once no installed version reads them (expand then contract).
