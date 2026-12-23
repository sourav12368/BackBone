# 0045: Deliver approval links and show one-time results

- Status: Accepted
- Date: 2026-12-22
- Decided by: the owner, 23 Dec 2026 ("Yes to all" on the coordinator's list: email approval links through one shared outgoing queue)

## Context

`people.approval_link_issue` makes a single-use link for one named approver and returns the token once (issue #169). Nobody receives it yet, for two reasons that both need core work:

1. **No email path a plugin can use.** Password reset mail (decision 0022) is not a general outbox. The message lives in `password_reset.outbox_enc`, encrypted with the reset code, and `core::actions::reset::claim` and `finish` plus one worker loop send exactly that row with the one template `reset-body`. Queueing a second kind of message would need a generic outbox table (recipient, template key, encrypted payload, attempts, lease, next attempt), claim and finish functions, a worker loop that renders more than one template and builds an absolute link from a configured base URL, cleanup, retry limits and tests. That is well over a small change and belongs in core under its own decision.
2. **No way to show a one-time result on a screen.** A screen form posts to `/app/{id}/do/{action}` and the browser is redirected back to a page. The action's result reaches only a script that asks for JSON, so a plain form cannot show a token (or any value) once.

The People screens avoid the second gap for identity numbers by making the reveal page itself run the audited reveal action (the session cookie is `SameSite=Strict` and screens are never cached). That is acceptable for a read that only records who looked. It is not acceptable for creating a link, which writes a row.

## Decision

**Option A: a generic outbox in core.** Add `outbox_message` (company, recipient person, template key from a closed set, sealed payload, state, attempts, lease, next attempt, error code) and keep password reset working unchanged beside it. Plugins queue a message from inside their own action's transaction through `core::actions::outbox::queue`, so the link and its email commit together or not at all. The worker renders templates from its Fluent file; the link is `{PUBLIC_ORIGIN}/app/people/approve/{token}`, and `PUBLIC_ORIGIN` must be https (or `http://localhost` for development). Only the named approver's own address is ever used, and it is read from `person.email` when the worker sends, never stored on the message.

Details:

- Templates are a closed enum in code and a check constraint in the table. The first is `ApprovalLink`, whose payload is only the relative path with the token. The payload is sealed with the field key, bound to table, column and row, and blanked when the message is sent or has failed for good.
- States are `queued`, `sending`, `sent` and `failed`. A worker leases one message for ten minutes; a crashed worker's lease runs out and the message is offered again. Three attempts, 1 and 5 minutes apart, then `failed`. Only a short code is kept (`send_failed`, `origin_config`, `recipient_inactive` and so on), never a server message or an address.
- A message whose recipient is inactive, erased or has no address is failed without sending. With mail disabled (`SMTP_RELAY` and `SMTP_FROM` unset) messages stay queued.
- Sent messages are removed after 30 days and failed ones after 90, one audited row at a time by a system action, the same pattern as reset clean-up. These periods are fixed in code, not owner-set retention rules.
- The system actions reuse the password-reset system authority; no new authority kind was added.
- The email digest sender in the reports plugin moved to this queue (see 0046 point 9). It uses a second template, `Rendered { subject, body }`: text the plugin already wrote, validated strictly (subject one line, body CRLF or LF only, no other control characters, 150 and 850 bytes so the sealed payload stays within the field seal's 1024 bytes). The worker sends it as written and needs no site address for it. A system action (which has no person, so no company) queues with `queue_system`, which names the company from its own rows and refuses any actor but the system; `status` lets the queuing plugin read a message's state. Migration `0029_outbox_rendered.sql` only widens the template check.
- Until a person has an email address and the worker has a relay, approvers still decide from the pending list.

Options B (a one-time result flash) and C (do nothing) were not chosen. Showing a link on screen once is still not offered; the link is only ever emailed.

## Consequences

A makes email delivery possible for later plugins too, at the cost of a new table, a worker loop and a retention rule for sent messages. The queue never holds an address, and tokens stay out of logs, events and the audit trail. A message that fails three times is not retried again and is visible only to the database owner until clean-up, so a later screen for failed messages may be needed.
