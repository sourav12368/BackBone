# 0026: Retention settings are typed, named honestly and changed with a reason

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner direction (review notes)
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Retention rules used a free-text `data_type` and a column called `enabled`. Both caused trouble:

- A free-text type let a typo invent a category (`payroll_rule`, `Session Data`) that looked configured but matched nothing. The processing register links to these rows by slug, so the set must be predictable.
- `enabled` reads as "start deleting". Saving a rule never deletes anything; enforcement is a separate milestone. A person could reasonably believe they had switched on deletion when they had not.
- A save overwrote the row with no record of what changed or why. The processing register already keeps append-only revisions, so retention was the odd one out.

## Decision

1. **One closed set in the domain.** `retention::DataType` lists exactly the categories Backbone can retain: staff accounts, sessions, password reset codes, audit log, personal data exports, consent records, erasure records and the processing register. Input deserialises to the enum, so an unknown value is refused before any write; output is the enum, so a caller cannot see a slug that is not in the set.
2. **The database keeps the text column.** `processing_activity.retention_data_type` is a text foreign key, and a PostgreSQL enum would turn every future category into a migration of a column other tables reference. The type is enforced in the domain, and the migration documents that a value written by an older release is preserved rather than rejected on upgrade. `list` treats an unknown stored value as a data problem to fix (`storage`), not a user error.
3. **The switch is `in_force`.** The migration adds it, backfills from `enabled`, and a trigger keeps both columns equal in both directions for one release. New code writes both; the previous release writes `enabled`; either version reads the truth. The contract step (drop `enabled`) is recorded in the migration and happens once no install runs the previous release.
4. **Every save is justified and kept.** A save requires a justification of 3 to 500 characters. Each save appends a `retention_rule_revision` row with the days, the switch, the justification, the actor, the revision number and the time. Revisions are append-only for the application role: no update, delete or truncate grant. History is read per data type, newest first, through `core.retention_history`.
5. **Saving still deletes nothing.** The switch says a rule is in force; a scheduled enforcement job is a later milestone with its own decision, dry-run and audit.

## Consequences

- Adding a retention category is a code change and a seeded rule, not a value typed into a form.
- A rule that an older release saved under an unknown slug is not silently rewritten or hidden; it surfaces as a storage problem for an operator to reconcile, and its linked register entry still works.
- Two columns exist for one release. Queries and grants must include both, and the trigger must be removed with the column.
- Changing a retention period or switch is now a documented decision with an author, which is what an auditor asks for.
- The next milestone can build deletion on a stable, typed set instead of parsing slugs.
