# 0045: Deliver approval links and show one-time results

- Status: Proposed
- Date: 2026-12-22
- Decided by: Proposed by Claude (people plugin build)

## Context

`people.approval_link_issue` makes a single-use link for one named approver and returns the token once (issue #169). Nobody receives it yet, for two reasons that both need core work:

1. **No email path a plugin can use.** Password reset mail (decision 0022) is not a general outbox. The message lives in `password_reset.outbox_enc`, encrypted with the reset code, and `core::actions::reset::claim` and `finish` plus one worker loop send exactly that row with the one template `reset-body`. Queueing a second kind of message would need a generic outbox table (recipient, template key, encrypted payload, attempts, lease, next attempt), claim and finish functions, a worker loop that renders more than one template and builds an absolute link from a configured base URL, cleanup, retry limits and tests. That is well over a small change and belongs in core under its own decision.
2. **No way to show a one-time result on a screen.** A screen form posts to `/app/{id}/do/{action}` and the browser is redirected back to a page. The action's result reaches only a script that asks for JSON, so a plain form cannot show a token (or any value) once.

The People screens avoid the second gap for identity numbers by making the reveal page itself run the audited reveal action (the session cookie is `SameSite=Strict` and screens are never cached). That is acceptable for a read that only records who looked. It is not acceptable for creating a link, which writes a row.

## Decision

Proposed, for the owner to choose:

- **A. Generic outbox in core (recommended for delivery).** Add `outbox_message` (company, recipient person, template key, `payload_enc`, state, attempts, lease, `next_attempt`) and have password reset keep working unchanged beside it. Plugins queue a message from inside their own action's transaction through one core function, so the link and its email commit together or not at all. The worker renders templates from the Fluent file; the link is `{base URL}/app/people/approve/{token}` with the base URL from configuration. Only the named approver's own address is ever used.
- **B. Result flash in core and web.** A screen action may return a one-time text. The web layer keeps it server side for one request, keyed to the session, and renders it on the page it redirects to, then forgets it. This also lets a plain form show an issued link to the issuer (who can then pass it on) and removes the need for GET reveal pages.
- **C. Do nothing more.** The link is issued and audited but only reachable by a script (JSON), so approvers decide from the pending list instead. Least work, and the link feature stays unused.

Until one is accepted the People screens offer decisions from the pending list (people with `people.approve` over the requester) and do not offer to issue links.

## Consequences

A makes email delivery possible for later plugins too, at the cost of a new table, a worker loop and a retention rule for sent messages. B is small but touches core and web, so it goes through `lane:core` with a refusal test for another session's flash. Both A and B keep tokens out of logs and out of the audit trail. The `/app/people/approve/{token}` page is not built until delivery exists.
