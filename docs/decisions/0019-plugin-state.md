# 0019: Enforce live plugin switches

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

The binary contains plugins while each install chooses its enabled set. Configuration changes must take effect without rebuilding the router or restarting workers.

## Decision

Embed TOML manifests and validate identities, capabilities and required dependencies at startup. Reject dependency cycles. Only the owner may change the enabled set. Check prerequisites and dependants under the exclusive access lock, returning blockers instead of cascading.

Resolve state from PostgreSQL for every menu, route, action and worker dispatch. Return 404 for disabled routes. Retain plugin data, including it in privacy and retention operations.

## Consequences

The catalogue is fixed for a binary release. State checks add database work. New workers and screens must check the same state as the action runner.
