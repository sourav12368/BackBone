# 0001: Build from scratch, nothing from Ever Gauzy

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner

## Context

The earlier DshinezOS ran on a fork of Ever Gauzy (AGPL-3.0). The owner was not satisfied with it.

## Decision

Backbone is written from scratch. No code, schema or UI is copied from Gauzy or any other AGPL or GPL project. Other projects may be studied for ideas only (see [REFERENCES.md](../REFERENCES.md)).

## Consequences

No license obligations from the old fork. Agents must never paste code from reference projects, and `cargo deny` enforces a license allowlist once code exists.
