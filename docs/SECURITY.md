# Security

## Principles

1. Deny by default. Every read and action checks permission and scope on the server.
2. One action layer, so there is one place to audit.
3. Least data: collect what a feature needs, encrypt what is sensitive, delete or anonymise on request.
4. Every security-relevant change is in the audit log.

## Controls

| Area | Control |
| --- | --- |
| Transport | HTTPS only, HSTS, strict CSP, secure headers. The app itself puts `nosniff`, `Referrer-Policy: same-origin` (not `no-referrer`: with that policy browsers send `Origin: null` on form posts and the same-origin check refuses them) and a strict CSP (`default-src 'none'; frame-ancestors 'none'; base-uri 'none'`) on every response it sends, errors and redirects included (`web::harden`); a page may set a stricter or board-specific CSP of its own. The proxy adds HSTS. Tests: `every_response_carries_the_baseline_headers`, `scripts/check-proxy.py` |
| Sign-in | Argon2id; rate limit and lockout (ten failures in 15 minutes lock the account for 15 minutes, kept in the database, decision 0047); TOTP required for owner, admins and anyone who sees pay; passkeys later |
| Sessions | Server-side, HTTP-only, SameSite=Strict cookies; expiry; revocable from Admin; all ended on deactivation |
| CSRF | Same-site cookies plus origin checks on every state-changing request |
| Authorization | Capability + scope checks in every action and read; PostgreSQL RLS on pay and personal tables (pay and people tables; decision 0048, accepted) |
| Data at rest | Field-level encryption for salary, bank, ID numbers, phone numbers; key outside the databaseSealed values use `backbone_core::fields`, a thin layer over the install's one `FieldKey` (XChaCha20-Poly1305, random nonce; no second cipher implementation). Associated data is `{table}.{column}:{row id}`, so a value cannot be moved to another row or column; it also cannot be mistaken for an authenticator seed, whose context is `totp.seed:{person}`. The key is the same `FIELD_KEY`. |
| Secrets | Meta/WhatsApp credentials, when introduced, must be encrypted and decrypted only by their worker. M1 reset mail uses a private implicit-TLS relay (`SMTP_RELAY`) and sender (`SMTP_FROM`) with no SMTP login; only worker code reads these settings. Web and worker currently share one app process/container, the `app` DB role and `FIELD_KEY`, so this is not OS-process, DB-role or key isolation. |
| Webhooks | Meta and WhatsApp signatures verified before anything is stored; source tokens for web forms |
| One-time links | Approval links are single-use, short-lived, scoped to one decision, audited |
| Password reset | 15-minute single-use code; encrypted outbox; cleanup-only worker when SMTP is absent; never claims active unexpired mail without a relay; deletes only expired or inactive-person requests, one audited row at a time |
| Staff invitations | Single-use code generated only at worker claim time (empty marker payload in `outbox_message`), stored as a SHA-256 digest with provisional 24-hour expiry and fixed `/accept-invite` URL (code entered separately, never in URLs); exchanged atomically for an independent 15-minute setup challenge and encrypted per-person TOTP seed before showing the key once; activation verifies fresh TOTP and 15–256 char password, consumes the TOTP step, creates no session until normal sign-in, grants no roles automatically, and is invalidated on resend, deactivation, erasure or expiry |
| Outgoing email | One shared queue (`outbox_message`, decision 0045): closed set of templates (`approval_link`, `rendered`, and worker-only `staff_invitation`), payload sealed with the field key and blanked when done, recipient address read from `person.email` at send time and never stored, links built from `PUBLIC_ORIGIN` only when it is https (or localhost), error codes only, three attempts, inactive or erased recipients failed unsent (invited-only for `staff_invitation`), finished rows removed after 30 days (sent) or 90 (failed) one audited row at a time |
| Logs | Structured, with secrets and personal data redacted |
| Event history | Append-only for the app role: insert references only, no update, delete or truncate; payload columns are reserved and unused |
| Dependencies | `cargo audit` and `cargo deny` in CI; license allowlist excludes AGPL/GPL/SSPL |
| Exports | CSV cells are escaped so a stored value cannot run as a spreadsheet formula (`core::csv`) |
| Server | SSH keys only, firewall (80, 443, SSH), automatic security updates, non-root containers |
| Backups | Encrypted, offsite, restore-tested weekly |

## Production credential custody and recovery

Use one private, encrypted host directory per install outside the checkout,
data archives and brand kit. Run as the secret-store owner with Python 3
and age. Disable shell tracing and core dumps. Never use shared identities.

1. On an offline device run `age-keygen -o identity` and
   `age-keygen -y identity > recipient`. Verify the public recipient with
   the custodian. Only transfer that public file to the VPS. Use compatible
   age versions at both ends for classic or hybrid native keys.
2. For a **new database only**, run
   `python3 deploy/credentials.py init /etc/install/keys /etc/install/recipient`.
   Repeats check the original files. A lost directory needs recovery.
   Store `escrow.age` off-host and the matching manifest independently in
   the custodian's trusted records. The checksum alone cannot authenticate
   a replacement archive and manifest supplied together.
3. Before starting services run `python3 deploy/credentials.py check /etc/install/keys`.
   Mount only the required files read-only. The app needs APP_DB_PASSWORD
   and FIELD_KEY, the database and migrator need POSTGRES_PASSWORD,
   enrolment also needs FIELD_KEY and grants need both database passwords.
   Never put values in Compose arguments, logs or the image.
4. After loss, take services offline. In a clean isolated recovery environment
   use `python3 deploy/credentials.py recover /secure/new escrow.age manifest identity`.
   Require a private 0600 identity. Check the new directory and transfer it
   via the secret store. Leave the identity offline. Verify a staging sign-in
   with an enrolled authenticator and a synthetic reset using a private mail
   sink before restoring service. Keep traffic closed on any mismatch.
5. To rotate database passwords, run `python3 deploy/credentials.py rotate-db /secure/next recipient /secure/current`.
   Stop services, escrow the new set, update the administrator password
   interactively with psql's password prompt and reapply restricted grants
   with the new files. Recreate consumers and verify readiness and sign-in.
   If unsuccessful, restore both role passwords and mounts together.
   Field-key compromise needs reviewed re-encryption and a plan for old
   backups. Generating a new field key would lose access to existing data.

Run `scripts/check-credentials.py` with Python and PyNaCl as in the offline
key recovery workflow. It uses an encrypted synthetic TOTP seed. Record
only pass or fail and the custody date in the issue.

## Privacy

- India's DPDP Act applies to staff and lead data; GDPR for clients abroad.
- Consent recorded for a staff member's named purpose, with a server-recorded source, notice version and time. Staff consent is never used for marketing to leads or WhatsApp contacts.
- Marketing permission is separate from staff consent and is per channel (email, SMS, WhatsApp, phone). A permission names its basis: consent, soft opt-in (existing customers only, and only for individuals and sole traders) or legitimate interests (corporate subscribers only). Withdrawal, complaint, hard bounce or a manual decision writes a permanent suppression row, and every marketing send checks it before sending.
- Marketing identifiers are not stored in clear: a keyed hash for matching and suppression checks, plus ciphertext for the screen that shows what was agreed. The suppression list is hash-only and cannot be enumerated.
- Consent purposes and notice versions are bounded machine-readable slugs; active consent is unique per person and purpose, and withdrawal is timestamped. The capture method (`source`) is set by the server, never accepted from the caller, and each record names the notice version the person was shown (`unrecorded` for rows created before that was captured). A person reads and changes only their own records at `GET /gdpr/consent` and the two POST routes, which check origin.
- Exports are bounded and rate limited. One section of a personal-data export may hold at most 10,000 rows and the processing register and breach register exports at most 5,000; a larger result returns `action.too_large` (HTTP 413 with a plain page) and is never cut short. The download routes allow each session 8 downloads a minute and each address 60, reusing the sign-in attempt window, and answer 429 with a plain page beyond that. Background jobs and short-lived download links would mean storing archives, which this design avoids, so they need a separate decision.
- A test (`EXPORT_LEDGER` in `crates/core/src/actions/tests.rs`) fails when a table with a foreign key to `person` is neither exported nor excluded with a written reason, and when the ledger lists a table that no longer references `person`. A new table cannot be added without deciding whether a person can ask for its rows.
- Personal-data exports are generated in memory, audited and returned with no-store headers. They include only the caller's current password-reset request timestamps and allowlisted status history; they omit reset codes, code digests, leases, ciphertext/outbox payloads, retry and worker counters, password hashes, authenticator seeds, session token hashes, event payloads and raw audit snapshots. Reset status history is queried only by the authenticated person's subject UUID.
- Administrators with All-scope `admin.people` can export another person, including a deactivated one, through the same allow-list builder as the self export. The audit row records the administrator as actor and the person as subject with no values; the person gets a `person.exported` event. An anonymised person is reported as not found rather than exported.
- Erasure requires a second confirmation (the person's current email, compared and not stored), a fresh single-use authenticator code from the admin (step-up), and a recorded reason. It replaces direct person identifiers with a non-identifying tombstone, removes authentication and membership data, and detaches consent history. A legal hold (`person_hold`, append-only) or an in-force retention rule marked as a legal obligation blocks erasure until an administrator resolves it; the reason is kept in `person_erasure`, not in the audit log. Article 19 notifications to registered subprocessors are recorded as pending rows, and backups are covered by the replay rule in decision 0025. Immutable audit rows retain only opaque person UUID references for accountability; the action layer does not write raw before/after snapshots.
- Retention rules are declarative per data type from a closed set in the domain; the database keeps text slugs because the processing register links to them by slug. Saving a rule does not run deletion: the switch is `in_force`, not "delete now", and scheduled enforcement is a separate milestone. Every save requires a justification and appends a revision the app role cannot update or delete. Append-only audit is never deleted by retention jobs.
- Retention rule changes require All-scope `admin.settings`; data types are a Rust enum (an unknown value is refused before any write) and are never interpolated into SQL identifiers. `enabled` is kept in sync with `in_force` by a trigger for one release, then dropped.
- The processing register contains company-level categories and purposes plus controller/privacy contact details and administrator identifiers in revision history; it is not a store of individual subject records. Reads and writes are company-scoped and require All-scope `admin.settings`.
- The breach register holds categories and aggregate counts only. Narrative, category, reference and follow-up fields are screened and refuse an email address, a phone-like number of nine or more digits, or a UUID; this is a safety net, so staff are still told not to name people. Awareness is stored as an instant with an explicit offset, the original awareness time and first storage time cannot be changed (a trigger refuses it), each revision carries the server's own timestamp, and the 72-hour review time is computed from the instant in UTC. Revisions are append-only. Access is company-scoped and needs All-scope `admin.settings`, including history and export (`GET /gdpr/breach-register.csv` and `GET /gdpr/breach-register.pdf`). PDF export renders locally in memory from compile-time embedded fonts with no markup parser, external resolution or file/network access, and bounded pages and byte size. Nothing is sent to the authority or to individuals.
- The DPIA register links each record to a processing activity of the same company and holds categories and narrative only; the same identifier screen as the breach register applies. Revisions are append-only, approval is stamped by the server with the approver and time, and access (including history and export) needs All-scope `admin.settings`.
- The processing register is seeded with baseline Backbone activities at first install. Seeded retention periods are not in force (placeholders), not legal advice or deletion instructions; the owner must review controller/privacy contacts, lawful bases, processors, special-category conditions and retention periods. Existing consent-basis entries without a linked consent purpose are marked `needs_review` and must be linked to a recorded consent purpose before they can be saved again.
- Every processing-register save writes an append-only JSON revision. The application role can read and insert revisions but cannot update or delete them. CSV export requires All-scope `admin.settings` and returns no-store headers.
- Telemetry from client installs only as disclosed in the client contract; usage counts, never personal data.

## Audit process

Codex reviews every PR for security. Before go-live: full Codex audit, an independent security review and penetration test, a load test and a restore drill. No open high or critical findings at go-live.
