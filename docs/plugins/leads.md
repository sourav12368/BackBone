# Leads

Pipelines with client-named stages, leads, sources, round-robin assignment, duplicate flags, merge, a required next follow-up, a contact log, Radar and signed intake. Actions are listed in `docs/FUNCTIONS.md`; the manifest is `crates/plugins/leads/plugin.toml` and the tables are in `migrations/leads`.

## Rules worth knowing

- An open stage needs a dated follow-up; a won or lost stage clears it. A merged lead is a record only: it takes no stage move, contact or reassignment, and its history is read through the lead it was merged into.
- Scope is server-side: `own` sees leads the person owns, `team` adds teammates' leads, `all` the company. A person hands a lead over only if their scope covers both the old and the new owner.
- Round-robin gives a new lead to the next person holding `leads.edit` (the pipeline row is locked while it picks). Someone with no explicit `leads.edit` grant, such as a superadmin, is skipped.
- Duplicates by normalised email or phone are flagged, never blocked or merged automatically.
- Intake (web form, Meta lead ads) arrives through signed sources (decision 0043). The lead is fetched from Meta by id; nothing in a webhook body is filed.
- Other plugins reach Leads only through registered calls (decision 0041): `leads.lead_find_by_phone` for `whatsapp` and `leads.followup_set_automated` and `leads.lead_stage_kind` for `automation`.
- Screens (`/app/leads`): Radar and open leads; add a lead (`new`); a lead page (`lead/<id>`) to move a stage (a date is required to stay open and refused when closing), change the follow-up, log a contact, hand over, merge a flagged duplicate and erase; CSV import (`import`, pasted text, 1,000 rows); setup (`setup`: pipelines with their stages, sources, connected forms with revoke); connect a web form (`connect`, shows the secret once). Every post runs the same action as any other caller, so scope and refusals are the server's.
- My Work shows the owner's due follow-ups (`leads::followups::due`).

## Not built yet

- The Meta Graph client, the Meta webhook verification handshake, and mounting the Meta route (they need the owner's Meta page token and verify token).
- Rate limits on the public intake endpoint (M10), clean-up of old `intake_delivery` rows.
- Retention: leads are not yet a category in the closed retention set (decision 0026), so nothing deletes old leads on a timer; erasure on request is built (`leads.lead_erase`, export with `leads::erase::export`).
- The person-level privacy export and erase (`gdpr`) cover staff, not leads; a lead's request goes through the lead actions above.
- A pipeline board with drag and drop, editing an existing pipeline's stages from the screen, Meta connection from the screen, and the list of rows an import skipped (the screen says only that nothing was filed when every row is bad).
