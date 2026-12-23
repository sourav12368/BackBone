# 0018: Resolve role, group and personal grants

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

A staff member can have several roles and group exceptions. The permission grid needs to distinguish an unset permission from a deliberate refusal.

## Decision

A disabled company plugin is unavailable even to the owner. Otherwise the owner has full access. For everyone else an explicit refusal at any level takes precedence, including a refusal of the plugin's view capability. Absent entries are neutral. Use the widest remaining scope or deny if none exists.

Team covers the caller and people sharing an active team. A manager belongs to the team they manage. Evaluate permissions inside each query or action transaction.

## Consequences

Group grants can supply missing capabilities. The grid must distinguish off from unset. Broad team membership can expand visibility. Changes to grants and team membership must take the exclusive access lock.
