# 0021: Keep regional preferences on the company

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Regional preferences affect the whole install. Duplicating them in generic settings would make formatting inconsistent.

## Decision

Use the company locale, time zone, currency and week start. Require admin.settings with All scope to view or change the settings screen. The update action locks the company row and writes a settings.changed event and an audit entry in one transaction. Validate supported values in the application and database.

## Consequences

Internal formatting uses only these non-sensitive preferences. Adding a locale requires its dictionary and a compatible constraint update. Prevent changes that would reinterpret financial history before ledger data is introduced.
