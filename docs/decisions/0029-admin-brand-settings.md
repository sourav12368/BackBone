# 0029: Admin brand settings contract

- Status: Proposed
- Date: 2026-12-20
- Proposed by Claude, for the owner to change

## Context

Issue #68 adds a brand settings screen but needs an agreed list of fields. [Decision 0020](0020-runtime-brand-kit.md) loads the brand kit from files at startup, so changing identity needs a restart. Admins should change a few things themselves without touching the server.

## Decision

Admins may edit exactly three fields. Nothing else about the brand is editable in the app.

| Field | Rule |
| --- | --- |
| Company display name | 1 to 40 grapheme clusters, no control characters (same rule as kit labels) |
| Accent colour | One six-digit hex value, applied as the `primary` token. Rejected unless it meets 4.5 to 1 contrast against the page background and against its white text, and 3 to 1 for controls |
| Logo | Local PNG, up to 512 KiB and 2048 by 512 pixels, checked before decoding and re-encoded without metadata (same loader as 0020). Removing it falls back to the text name |

The values live in one company-level row, `brand_override`, added by an expand-only migration. The shell uses an override when set and the kit file otherwise. The vendor name, voice labels, fonts and other colour tokens stay in the kit.

Saving is the action `core.brand_update`: `superadmin` only, all fields validated together so an invalid update changes nothing, one audit entry, event `brand.changed`. The audit entry stores references, not the values ([decision 0027](0027-audit-references-only.md)).

## Consequences

Saved changes show in the shell without a restart. The contrast check protects accessibility from a bad pick. Adding a field later needs a new decision. If the owner wants a different field list, change the table above before issue #68 is built.
