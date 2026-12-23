# 0016: Recheck credentials before starting a session

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Password hashing takes time. Deactivation or credential changes may commit during verification. Sign-out should only wait for writes using the affected session.

## Decision

Bound blocking Argon2id work outside database transactions. Under the shared access lock, lock the person and recheck status, password hash and encrypted TOTP seed before advancing the accepted step. Use random 32-byte session tokens with only their SHA-256 digests stored. Expire sessions after eight hours. Use Secure, HttpOnly, SameSite=Strict host cookies.

Lock the current session row in shared mode during authenticated writes. Sign-out uses the shared access lock and deletes the matching row.

## Consequences

An outdated credential check cannot establish a session. Concurrent actions on unrelated sessions can proceed during sign-out. Credential and role changes must retain the exclusive access lock.
