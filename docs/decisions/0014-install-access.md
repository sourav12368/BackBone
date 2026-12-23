# 0014: Serialise access changes during actions

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

An install has one company. A role change or deactivation racing a write could invalidate a permission check before commit. First setup has no existing actor.

## Decision

Reserve transaction advisory lock 1 for access changes within each database. Acquire it exclusively for setup and access changes and in shared mode for ordinary writes. Read permissions after acquiring the lock under READ COMMITTED. Keep the lock through audit and commit.

Limit first setup to the install CLI. Read secrets from standard input. Allocate the first owner's UUID before creating the company and use it as audit actor. A constant unique index enforces one company.

## Consequences

Ordinary writes can proceed concurrently. Keep transactions short and perform expensive credential hashing outside the lock. Every future permission writer must use the exclusive path.
