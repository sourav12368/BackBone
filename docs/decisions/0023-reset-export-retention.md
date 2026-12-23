# 0023: Limit reset exports and separate retention policy from enforcement

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

A person can request an export while a password reset is pending. The delivery row contains both useful timestamps and sensitive material. Retention rule names are configurable, and a name alone cannot define which records are safe to delete.

## Decision

Derive the export subject from the authenticated actor inside the action. Include request time, expiry and status in JSON and CSV when a reset row exists. Exclude the code, digest, lease and encrypted payload. Erasure removes the entire reset row and detaches consent history. Keep audit references opaque and log no recipients or reset material.

Run reset cleanup independently of mail delivery and plugin visibility. Treat general retention settings as policy only until an explicit handler exists for the data type. Never construct deletion queries from rule names. Test each handler with disabled plugins and inactive accounts, and preserve append-only audit history.

## Consequences

Export tests must check both formats and cross-account isolation. The admin UI needs to distinguish policy from active enforcement. This decision authorizes no new deletion schedule.
