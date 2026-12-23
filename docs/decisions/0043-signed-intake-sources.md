# 0043: Signed intake sources

- Status: Accepted
- Date: 2026-12-22 (accepted 2026-12-23)
- Decided by: Proposed by Claude; accepted by the owner on 2026-12-23 ("yes" to the intake design). The owner also decided that old lead data is deleted by hand, never automatically (see the retention addendum).

## Context

M4 needs leads to arrive without a person at the keyboard: a web form on the client's site and Meta lead ads. Neither has a session. The rules say every change goes through an action with a permission check, and a request from the internet may not write around that. Decision 0037 solved the same shape for scheduled work: run one named action as the person who set it up, with their grants as they are at that moment.

## Decision

- Core owns the table `intake_source` (one row per connected source: web form or Meta lead ads) and `intake_delivery` (one row per delivery already handled).
- A person with `admin.settings` and company-wide scope connects a source. A random 32-byte secret is generated, shown once, and stored only sealed with the install's `FIELD_KEY` (XChaCha20-Poly1305, bound to the source id). A dump of the database alone cannot forge a submission. A source is revoked, never deleted.
- A request proves itself by an HMAC-SHA256 of its exact body with that secret, in hex, optionally prefixed `sha256=`. Verification is constant time and every failure is the same refusal.
- A verified request may run only the actions listed in `SIGNED_ACTIONS` (today `leads.intake`), through a new `AuthorityKind::SignedSource`. The action runs as the person who connected the source, with that person's current grant and scope, in their company. If they are inactive, lose `leads.edit` or the plugin is switched off, nothing is written. Revoking the source stops requests verified a moment earlier.
- Each delivery carries an id (the form's `delivery_id`, Meta's `leadgen_id`). It is claimed in the same transaction as the lead, so a retry is acknowledged and files nothing, and a refused payload does not use up its id.
- The Meta webhook carries only a lead id. The lead is fetched by id and nothing else in the webhook body is filed. The fetch is a function passed in, so tests use a local fixture. The Graph API client itself needs a page access token and is not built (owner-only credentials).
- Leads go to staff in turn when the connecting person has company-wide scope, otherwise to that person. They are due for follow-up on the day they arrive.
- The public route has a 64 KiB body limit and no cookie. Rate limits for it belong to the M10 abuse-limit work (#84).

## Consequences

An intake source is only as trusted as the person who connected it, and loses its power when they do. Adding another signed action is a core change with an ADR. Rotating a secret means connecting a new source and revoking the old one. The Meta route is not mounted until a Graph fetcher exists, because a route that always fails would make Meta retry forever.

## Addendum: sharing the field key and a WhatsApp source

`FieldKey::seal` and `open` take a purpose, bound in as associated data with the row id, and `FieldKey::hmac` gives a keyed hash for matching an identifier without storing it. `intake_source.kind` also allows `whatsapp` (plugin `whatsapp`), and `whatsapp.webhook_receive` joins `SIGNED_ACTIONS`. The WhatsApp plugin finds a lead by phone through the registered call `leads.lead_find_by_phone` (decision 0041), which only `whatsapp` may invoke.

## Addendum: Meta route, shared Graph client and delivery retention

- The Meta route (`/intake/meta/<source>`) is mounted when `META_PAGE_TOKEN` and `META_VERIFY_TOKEN` are set, so the owner only adds tokens. The page access token is held by the server and sent in an `Authorization` header; the verify token is compared in constant time; the challenge is echoed only when it is short and alphanumeric, for a live `meta_lead_ads` source. The source secret is the Meta app secret, which Meta makes, so it is connected with `connect_given` (16 to 200 characters, sealed like any other). A web form's secret is still made by the server, and a form can only save a secret the server offered (a tag made with the field key), so a person cannot choose a guessable one.
- Graph calls go through the trait `core::graph::Graph` (path, query, optional JSON body, token held by the implementation). `GraphClient` in the app implements it over HTTPS with rustls, 10 second timeout, 1 MiB answer cap, and refuses plain `http` except to a loopback host. `StandIn` answers from a queue for tests.
- `META_PAGE_TOKEN` is one token for every Meta source. A Meta source's signed delivery can name any lead id that token can read, so on an install with more than one company a source of one company could pull another company's lead. That is acceptable only for a single-company install; a multi-company install needs one page token per source before this route is used.
- An action may refuse a posted form with `ActionError::Refused(label key)`; the shared refusal page then shows that plain reason (still 400). Leads uses it to say that a lead that stays open needs a next follow-up date and a closed one must not have one.
- Retention (owner's decision, 2026-12-23): old lead data is deleted manually; nothing is deleted on a timer. Delivery records (`intake_delivery`) hold only an opaque delivery id and a time and stop a repeat being filed twice. `core.intake_delivery_purge` (`admin.settings`, company-wide) removes the ones older than a number of days the person types (at least 7). The retention category `intake_deliveries` (decision 0026) stays out of force, so no job will use it unless the owner later decides to automate it. The app role has `DELETE` on `intake_delivery` for this action only; `UPDATE` and `TRUNCATE` stay denied. A lead is deleted by hand with `leads.lead_erase`.
