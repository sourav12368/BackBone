# 0015: Verify the first owner's authenticator during setup

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

The first owner must use TOTP. A pending account would require an unauthenticated enrolment route. The ordinary action contract expects deserialisable input.

## Decision

Use a terminal-only setup path with a private capability. Keep setup authority outside deserialisable action data. Verify the authenticator before creating any rows, store the used step and bind authenticated encryption to the owner UUID and field purpose. Keep credentials off the command line, out of scrollback and out of logs.

## Consequences

Setup requires interactive terminal access. Ordinary actions still use the session-backed runner. Recovery codes require a separate reviewed recovery and revocation flow.
