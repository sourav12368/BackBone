# Leads

Pipelines with client-named stages, leads, sources, round-robin assignment, duplicate flags, merge, a required next follow-up, a contact log, Radar and signed intake. Actions are listed in `docs/FUNCTIONS.md`; the manifest is `crates/plugins/leads/plugin.toml` and the tables are in `migrations/leads`.

## Rules worth knowing

- An open stage needs a dated follow-up; a won or lost stage clears it. A merged lead is a record only: it takes no stage move, contact or reassignment, and its history is read through the lead it was merged into.
- Scope is server-side: `own` sees leads the person owns, `team` adds teammates' leads, `all` the company. A person hands a lead over only if their scope covers both the old and the new owner.
- Round-robin gives a new lead to the next person holding `leads.edit` (the pipeline row is locked while it picks). Someone with no explicit `leads.edit` grant, such as a superadmin, is skipped.
- Duplicates by normalised email or phone are flagged, never blocked or merged automatically.
- Intake (web form, Meta lead ads) arrives through signed sources (decision 0043). The lead is fetched from Meta by id; nothing in a webhook body is filed.
- Other plugins reach Leads only through registered calls (decision 0041): `leads.lead_find_by_phone` for `whatsapp` and `leads.followup_set_automated` and `leads.lead_stage_kind` for `automation`.
- Screens (`/app/leads`): Radar and open leads; add a lead (`new`); a lead page (`lead/<id>`) to move a stage (a date is required to stay open and refused when closing), change the follow-up, log a contact, hand over, merge a flagged duplicate and erase; CSV import (`import`, pasted text, 1,000 rows); setup (`setup`: pipelines with their stages, renamed, added to or emptied of stages in place, sources, connected forms with revoke, removal of old delivery records); connect a web form (`connect`, shows the secret once) or Meta lead ads (`connect-meta`); the result of an import that skipped rows (`import/done/...`, lines and reasons). Every post runs the same action as any other caller, so scope and refusals are the server's.
- My Work shows the owner's due follow-ups (`leads::followups::due`), each linking to its lead page.

## Meta lead ads

The route `/intake/meta/<source id>` is mounted only when `META_PAGE_TOKEN` (the page access token) and `META_VERIFY_TOKEN` (the string typed into Meta's callback setup) are both set. `META_GRAPH_BASE` may name a stand-in for Meta; it defaults to `https://graph.facebook.com/v21.0`, and plain `http` is accepted only for a loopback host. To connect: in Leads setup choose "Connect Meta lead ads", paste the Meta app secret, pick the pipeline, then give Meta the address shown on the setup page. A GET answers Meta's address check (the challenge is echoed only for the right token and a live Meta source); a POST must carry `X-Hub-Signature-256` made with the app secret, and each lead it names is read from Graph and filed once. A lead Meta cannot give us fails the delivery so Meta sends it again. The Graph client is `core::graph::Graph` (a trait, with a `StandIn` for tests) implemented by the app's `GraphClient`; WhatsApp can send through the same trait. Not exercised against Meta itself: no outbound access from the build environment, so the TLS path is tested only against a local stand-in.

## Retention: deleted by hand

The owner decided (23 Dec 2026) that old lead data is deleted manually and nothing is deleted automatically. Two things do it, both by a person: erasing a lead from its page (`leads.lead_erase`, with an export first if wanted), and "Remove old delivery records" on the setup page (`core.intake_delivery_purge`, `admin.settings` with company-wide scope), which removes the records of past deliveries older than the number of days typed (at least 7). Those records only stop a repeated delivery being filed twice, so a delivery repeated after its record is gone would be filed again. The retention category `intake_deliveries` exists but stays out of force; nothing reads it.

## Not built yet

- Wider rate limits and abuse limits (M10, #84): intake has an in-memory limit (120 a minute per source, 1,200 for the endpoint) only.
- Automatic retention of leads: by the owner's decision there is none; erasure is by hand (`leads.lead_erase`, export with `leads::erase::export`).
- The person-level privacy export and erase (`gdpr`) cover staff, not leads; a lead's request goes through the lead actions above.
- A pipeline board with drag and drop.
