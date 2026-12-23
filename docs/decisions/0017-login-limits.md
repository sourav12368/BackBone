# 0017: Limit sign-in attempts in memory

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Password verification is expensive. Storing each rejected attempt in Postgres would add writes and persist identifiers.

## Decision

Keep a rolling minute of accepted attempts in each process, capped at eight per normalised account, 60 per peer and 240 overall. Store HMAC digests under an ephemeral key. Ignore forwarded addresses until the deployment specifies trusted proxies.

## Consequences

Restarting clears the window. Clients behind one proxy share the peer limit. Review these limits, proxy configuration and persistent lockout during hardening.

Persistent lockout is added by decision 0047 (Proposed); the in-memory limits here stay.
