# 0025: Erasure is confirmed, justified, hold-aware and never rewrites history

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner direction (review notes)
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Erasing a person is the most destructive thing an administrator can do. It replaces the name and email with a tombstone, deletes credentials, authenticator seeds, sessions and memberships, detaches consent history, and cannot be undone.

The previous implementation took a bare person identifier. One click, no confirmation, no recorded reason, no way to stop it while litigation or a statutory retention duty applies. It also rewrote `event` rows (`created_by`, `subject`, `payload`, `error`) to hide the person, which meant the application's database role could rewrite the append-only event history at any time. That is a bigger integrity problem than the erasure it was hiding.

Two duties sit alongside the right to erasure: a controller must not destroy records it is legally obliged to keep, and under UK GDPR Article 19 it must tell everyone who received the data that the data was erased. Backups make both harder, because an encrypted backup cannot be edited.

## Decision

1. **Two-step confirmation with a recorded reason.** An erasure input carries the target, the target's current email typed again, and a reason of 3 to 500 characters. The email is compared case-insensitively with the stored value and is never written anywhere. A mismatch is refused with `action.confirmation`; a missing or oversized reason with `action.reason`. Nothing is written unless both pass.

   Retyping the target email confirms the target; it does not prove who the caller is. The caller also proves themselves again with a fresh authenticator (TOTP) code for their own seed. The code is checked before the transaction and consumed inside it with the same single-use step counter as sign-in, so a replayed, stale or other person's code is refused with `action.step_up`, and a failure later in the transaction gives the code back. Throttling wrong codes belongs with the erasure screen (M2), alongside the sign-in limits of decision 0017.
2. **The reason is recorded, not audited.** A new append-only `person_erasure` row stores the person, the actor, the time and the reason. Free text is personal data (decision 0023), so it lives in its own table with its own retention and erasure rules, never in `audit_entry`.
3. **Legal hold is an append-only record.** `person_hold` stores every hold and release with a required reason; the newest row is the current state. A hold blocks erasure with `action.held`. Setting or releasing a hold is `core.person_hold_set`, needs All-scope `admin.people`, refuses the caller's own record, is audited, and serialises with erasure through the same access lock.
4. **Retention is a stop sign.** An erasure is refused with `action.retention` while any retention rule is in force and marked as a legal obligation. Until retention data types are typed (issue #52), the action cannot know which rule covers the rows it destroys, so it refuses rather than guessing; the error names the rule's data type so an administrator can resolve it deliberately. Disabling or re-scoping that rule is an audited, justified change (issue #52), not a silent edit.
5. **Event history is read-only.** The action no longer updates `event` rows. The application role may insert only the reference columns (`id`, `created_by`, `kind`, `subject`) and may not update, delete or truncate. A person's UUID remains in history as an opaque reference; after anonymisation it names nobody. `event.payload` and `event.error` stay unused and reserved, and must not become a place for personal values.
6. **Article 19 notifications are recorded.** The erasure inserts one `person_erasure_notification` row, status `pending`, for every distinct subprocessor named in the company's processing register. Delivery is recorded by a later release (worker or admin action); the current release guarantees the list is complete and auditable, so a processor cannot be silently forgotten. The person's erasure response can state who was told.
7. **Backups do not undo an erasure.** Backups are encrypted, offsite, restore-tested weekly and kept for 35 days. They are never edited or selectively deleted, and they are never served as live data. After any restore, the restore runbook first replays `person_erasure`: every person with an erasure row is erased again on the restored copy before the install serves traffic, and the erasure rows are checked for the restored window. A restore therefore cannot resurrect an erased person, and a backup older than an erasure is still safe to keep.

## Consequences

- An erasure now needs two deliberate steps and a written reason; a rushed click on the wrong row writes nothing.
- An install that marks a retention rule as a legal obligation cannot erase anyone until that rule is resolved. That is intentionally conservative and is revisited when data types are typed.
- Any future feature that needs to review a person's activity must read `event` and `audit_entry`, not expect erased identifiers to be rewritten.
- Notification delivery is a visible backlog (`status = 'pending'`); it is not fire-and-forget.
- `person_hold`, `person_erasure` and `person_erasure_notification` are append-only for the app role, so correcting a mistake is a new row, never an edit.
- The reason is the one free-text field retained about an erased person. It is kept only as long as the erasure record is needed to explain the decision, and it is in scope for the retention work.
