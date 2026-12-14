# Security

## Principles

1. Deny by default. Every read and action checks permission and scope on the server.
2. One action layer, so there is one place to audit.
3. Least data: collect what a feature needs, encrypt what is sensitive, delete or anonymise on request.
4. Every security-relevant change is in the audit log.

## Controls

| Area | Control |
| --- | --- |
| Transport | HTTPS only, HSTS, strict CSP, secure headers |
| Sign-in | Argon2id; rate limit and lockout; TOTP required for owner, admins and anyone who sees pay; passkeys later |
| Sessions | Server-side, HTTP-only, SameSite=Strict cookies; expiry; revocable from Admin; all ended on deactivation |
| CSRF | Same-site cookies plus origin checks on every state-changing request |
| Authorization | Capability + scope checks in every action and read; PostgreSQL RLS on pay and personal tables |
| Data at rest | Field-level encryption for salary, bank, ID numbers, phone numbers; key outside the database |
| Secrets | Meta, WhatsApp and SMTP credentials encrypted, decrypted only in the worker that uses them |
| Webhooks | Meta and WhatsApp signatures verified before anything is stored; source tokens for web forms |
| One-time links | Approval links are single-use, short-lived, scoped to one decision, audited |
| Password reset | 15-minute single-use code; encrypted outbox; cleanup-only worker when SMTP is absent; never claims active unexpired mail without a relay; deletes only expired or inactive-person requests, one audited row at a time |
| Logs | Structured, with secrets and personal data redacted |
| Dependencies | `cargo audit` and `cargo deny` in CI; license allowlist excludes AGPL/GPL/SSPL |
| Server | SSH keys only, firewall (80, 443, SSH), automatic security updates, non-root containers |
| Backups | Encrypted, offsite, restore-tested weekly |

## Privacy

- India's DPDP Act applies to staff and lead data; GDPR for clients abroad.
- Consent recorded for leads and WhatsApp opt-in, with source and time.
- Consent purposes and sources are bounded machine-readable slugs; active consent is unique per person and purpose, and withdrawal is timestamped.
- Exports are bounded and rate limited. One section of a personal-data export may hold at most 10,000 rows and the processing register export at most 5,000; a larger result returns `action.too_large` (HTTP 413 with a plain page) and is never cut short. The three download routes allow each session 8 downloads a minute and each address 60, reusing the sign-in attempt window, and answer 429 with a plain page beyond that. Background jobs and short-lived download links would mean storing archives, which this design avoids, so they need a separate decision.
- Personal-data exports are generated in memory, audited and returned with no-store headers. They omit password hashes, authenticator seeds, session token hashes, reset-code material, event payloads and raw audit snapshots.
- Administrators with All-scope `admin.people` can export another person, including a deactivated one, through the same allow-list builder as the self export. The audit row records the administrator as actor and the person as subject with no values; the person gets a `person.exported` event. An anonymised person is reported as not found rather than exported.
- Erasure replaces direct person identifiers with a non-identifying tombstone, removes authentication and membership data, clears event payloads, and detaches consent history. Immutable audit rows retain only opaque person UUID references for accountability; the action layer does not write raw before/after snapshots.
- Retention rules are declarative per data type. Saving a rule does not run deletion; scheduled enforcement is a separate milestone, and append-only audit is never deleted by retention jobs.
- Retention rule changes require All-scope `admin.settings`; data-type slugs are validated and are never interpolated into SQL identifiers.
- The processing register contains company-level categories and purposes plus controller/privacy contact details and administrator identifiers in revision history; it is not a store of individual subject records. Reads and writes are company-scoped and require All-scope `admin.settings`.
- The processing register is seeded with baseline Backbone activities at first install. Seeded retention periods are disabled placeholders, not legal advice or deletion instructions; the owner must review controller/privacy contacts, lawful bases, processors, special-category conditions and retention periods. Existing consent-basis entries without a linked consent purpose are marked `needs_review` and must be linked to a recorded consent purpose before they can be saved again.
- Every processing-register save writes an append-only JSON revision. The application role can read and insert revisions but cannot update or delete them. CSV export requires All-scope `admin.settings` and returns no-store headers.
- Telemetry from client installs only as disclosed in the client contract; usage counts, never personal data.

## Audit process

Codex reviews every PR for security. Before go-live: full Codex audit, an independent security review and penetration test, a load test and a restore drill. No open high or critical findings at go-live.
