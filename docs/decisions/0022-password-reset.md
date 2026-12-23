# 0022: Deliver single-use password codes through the worker

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Unauthenticated visitors can request a password change. Email links may be prefetched and request URLs may be logged. Delivery can fail after a request commits.

## Decision

Use a random 128-bit code entered with the enrolled authenticator. Store the digest and an encrypted delivery payload for at most 15 minutes. Supersede previous codes. Attribute requests and delivery actions to the system using a reserved creator UUID and a system discriminator with no person foreign key. Attribute completion to the verified person.

Claim delivery under a short lease with bounded retries. Clear ciphertext after successful delivery or expiry. Change the password, consume the code and authenticator step, revoke sessions and audit in one transaction.

## Consequences

Unknown addresses receive the same public response without creating records. Audit readers must account for system actions. Only worker code reads `SMTP_RELAY` and `SMTP_FROM`. In M1, the web server and worker start in the same app process and share the app database role and `FIELD_KEY`; this is a code boundary, not OS-process, DB-role or key isolation. A separate worker process and key/credential provisioning are deferred. A mail provider may see duplicate delivery after a crash, but each code works at most once.

## Relay configuration

Set both SMTP_RELAY (a private relay hostname) and SMTP_FROM (a sender mailbox). The relay must restrict access to this deployment and accept implicit TLS on port 465 with a trusted certificate for the hostname. Review provider location and retention before use. The worker has no SMTP login or plaintext fallback. Missing configuration disables delivery. Partial or malformed configuration prevents startup. Only tests use a sink.
