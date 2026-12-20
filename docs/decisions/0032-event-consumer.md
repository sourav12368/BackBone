# 0032: Durable delivery to each event consumer

- Status: Proposed
- Date: 2026-12-20
- Proposed by Codex

## Context

One processed timestamp cannot represent multiple subscribers. A crash between changing My Work and acknowledging an event can duplicate the change (#143, #145, #146).

## Decision

Use the existing PostgreSQL queue and in-process worker. Core actions create one delivery per event and registered subscriber with a unique pair key, and mark fan-out complete atomically. Claim bounded batches with row locks and SKIP LOCKED. Commit a lease token and expiry before calling a handler. Only the matching lease can acknowledge, retry or quarantine a delivery.

Dispatch only registered handlers after checking company, plugin switches and the narrow consumer authority. A handler invokes a public action that records its receipt and applies the effect, event and audit atomically. Duplicate receipts return the prior result without another effect. Suppress feedback by subscribing only to declared source kinds. Keep disabled plugins pending. Retry transient failures with capped backoff and quarantine after eight attempts. Store error codes only. Restrict replay to authorised company administrators and audit it.

## Consequences

Delivery is at least once. Test concurrent workers, a crash after commit, lease expiry, two consumers, disabled plugins, poison messages and replay. Stop workers during rollback and retain deliveries. Do not run a legacy worker against a partially fanned-out queue.
