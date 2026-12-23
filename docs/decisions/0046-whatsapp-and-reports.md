# 0046: WhatsApp inbox, opt-in sending and owner digests (M7)

- Status: Accepted
- Date: 2026-12-22
- Decided by: Claude (design choices that are easy to change; the owner may reverse any of them). Accepted by the owner on 2026-12-23.

## Context

M7 adds two plugins. `whatsapp` talks to the WhatsApp Cloud API: settings with an encrypted access token, a signed webhook, opt-in records, approved templates, template sends, replies inside the 24-hour window, and a shared inbox linked to leads. `reports` gives role dashboards and scheduled owner digests by email and, if switched on, WhatsApp.

There are no Meta credentials yet and nothing may be sent to a real service. Decision 0024 already fixed the marketing permission model, decision 0041 the cross-plugin calls and decision 0043 the signed intake sources.

## Decision

### WhatsApp

1. **Stand-in first.** A `Sender` is the only code that would talk to Meta. It has two implementations: the stand-in, which records what would have been sent and answers with a made-up provider id, and the Graph sender, which posts through the shared `core::graph::Graph` client. Settings carry a `mode` of `stand_in` or `live`; `live` is refused until a token is stored. The Graph sender is used only for a company that is `live` with a token; everything else, and every test, uses the stand-in.
2. **Send is a queue, not a call.** `whatsapp.send_template` and `whatsapp.reply` check everything in one transaction (opt-in, suppression, window, template approved, plugin on), write an outbound message in state `queued` and return. The worker takes queued messages one at a time with a lease and hands them to the `Sender`, then records `sent` or `failed`. No network call happens inside an action.
3. **No opt-in, no message.** A send to a number without a live `whatsapp` marketing permission (decision 0024) is refused with `Denied`, and so is a send to a suppressed number. A reply inside the 24-hour window to someone who messaged first is a service reply, not marketing, and needs no permission; it still checks suppression. A template send always needs permission.
4. **Window.** The window opens when the contact's last inbound message arrives and lasts 24 hours by the database clock. Free-form replies outside it are refused (`Conflict`); the screen says to send a template.
5. **Inbound.** The Meta webhook is a signed intake source of kind `whatsapp` (decision 0043). `whatsapp.webhook_receive` is a signed-source action. It records the message once (the Meta message id is the delivery id), finds or creates the contact, asks Leads for the lead with that number through the call `leads.lead_find_by_phone`, and publishes `whatsapp.message_received`. Status callbacks (`sent`, `delivered`, `read`, `failed`) update the outbound message. A STOP message from a contact writes a permanent suppression. The words are English only (`stop`, `unsubscribe`, `opt out`, whole message, any case); other languages need an owner decision on the list. Consent is checked when a message is queued and again when the worker claims it, so a STOP that arrives in between fails the message as `suppressed` instead of sending it.
6. **Identifiers.** Numbers are normalised the way Leads does, stored as an HMAC for matching and as ciphertext for display (decision 0024 point 8). The access token is sealed with the install field key and only the worker opens it. Message text is kept in the database, is covered by the retention rules for personal data, and is never written to audit or events.
7. **Leads link.** A conversation stores the lead id it was matched to; it does not read Leads tables. A number with no lead shows as "Not linked to a lead yet" in the inbox.

### Reports

8. **Counts come from the event log.** A digest and a dashboard count rows of the core `event` table by kind for a company-local day, week or month. Reports reads no other plugin's tables, so it works with whichever plugins are switched on. Scope follows decision 0018: own counts events the person created, team counts the people they share a team with, all counts the company.
9. **Digests.** `reports.digest_schedule` saves one schedule per person and frequency (daily, weekly, monthly), channel (email or WhatsApp) and local send time. The worker's scheduler builds each due digest once per schedule and period, stores it, and queues it. Email is queued, not sent, by Reports: the worker renders subject and plain text with the brand kit and hands them to the shared outgoing queue (decision 0045) through the system action `reports.digest_email_queue`, in one transaction with the digest's move to `handed_over` (it stores the queue message id, with no foreign key because the queue cleans up on its own schedule). The worker's mail loop sends the message with the same relay as password reset, reading the address at send time. The delivery pass later copies the queue's outcome onto the digest (`sent` or `failed`) with `reports.digest_mark`, so a digest never shows `sent` before the relay accepted it and is never queued twice. A digest handed over while no relay is configured stays `handed_over` and the message waits in the queue. WhatsApp goes through the call `whatsapp.digest_send`, which sends a template to a number that has opted in; a digest is never sent to a number without opt-in.
10. **Idempotent.** A digest is unique per schedule and period, so a restarted scheduler never sends twice.

### Cross-cutting

11. **System authority for background work.** A new `AuthorityKind::System` and `run_system` let the worker run a named action as the system actor, with no session, no delegator and no company on the access. The list is closed (`SYSTEM_ACTIONS` in core): adding a name is a core change with a decision record. Each listed action takes its company from the rows it works on, writes only through the action layer, and is audited as the system. Finance uses the same list for its recurring and overdue runs (decision 0045 is withdrawn in favour of this). WhatsApp uses it for `whatsapp.outbound_claim` and `whatsapp.outbound_finish`; Reports for building, marking and queueing digests (`reports.digest_email_queue` was added with the move to the outgoing queue; the list has eight names).
12. **A shared inbox.** WhatsApp conversations belong to the company, not to one person. `whatsapp.view` and `whatsapp.send` therefore open the whole inbox at any scope; the scope does not narrow it. Lead links are resolved under the caller's own Leads scope.
13. Core changes are kept small and separate: the marketing permission helpers (record, withdraw, check, suppress) used by the WhatsApp actions, two calls in `CALLS`, and the `whatsapp` source kind.
14. Tests never reach Meta or a real mail relay; they use the stand-in, the core stand-in Graph and the stub mail transport.
15. **Live sending is per company.** The worker looks up the settings of the company of the message it claimed, never "the" live company, so a second company can never send with the first one's token. A company that is not live, or has no token, only ever reaches the stand-in.

## Consequences

- The owner must supply: a Meta Business account and WhatsApp Cloud API phone number id, a permanent access token, the app secret for webhook signing, approved message templates, and an SMTP relay. With those saved and the company switched to `live`, the worker sends through Meta; until then nothing leaves the machine.
- Counting events means the digest is only as rich as the events plugins publish. Adding a line to a digest is a one-line change to a kind list.
- A queued message that the worker cannot send stays visible as `failed` with a plain reason; nothing retries forever.
