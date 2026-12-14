# 0006: Core plus plugins, switched per company, role and person

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner

## Context

Different businesses need different features, and the owner wants to sell one product to all of them.

## Decision

The core is the database, sign-in, people, permissions, audit log and app shell. Every feature is a plugin that a super admin switches on or off per company, role or person from a GUI. Details in [PLUGINS.md](../PLUGINS.md).

## Consequences

Plugins own their tables and talk to each other only through actions and events. Switching a plugin off must never break the core.
