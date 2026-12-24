# Build plan (for the coding agent)

You are building Backbone v1 end to end. Read [AGENTS.md](../AGENTS.md), [UBIQUITOUS_LANGUAGE.md](../UBIQUITOUS_LANGUAGE.md) and [CODING.md](CODING.md) first, then work through the milestones below **in order**. Each milestone ends with its definition of done. Do not start the next one until every box is true and CI is green.

The owner will have the finished work audited afterwards. Make that easy: small commits, one PR per milestone (or smaller), and keep [FUNCTIONS.md](FUNCTIONS.md) and the decision records current as you go.

## Inputs

| What | Where |
| --- | --- |
| Product, users, scope | [PRODUCT.md](PRODUCT.md) |
| Architecture and stack | [ARCHITECTURE.md](ARCHITECTURE.md) |
| How code is organised, data model, conventions | [CODING.md](CODING.md) |
| Plugin contract | [PLUGINS.md](PLUGINS.md) |
| Every action to build | [FUNCTIONS.md](FUNCTIONS.md) |
| Security controls | [SECURITY.md](SECURITY.md) |
| Install, release, rollback | [DEPLOYMENT.md](DEPLOYMENT.md) |
| Why things are the way they are | [decisions/](decisions/README.md) |

## Market facts that shape the code

Backbone is sold to companies in the **UK and EU** ([decision 0011](decisions/0011-uk-eu-market.md)).

- **GDPR and UK GDPR**: personal data export, erasure (anonymise), consent records, a record of processing, retention settings. Built into core, not bolted on.
- **Hosting**: each install runs in a UK or EU data centre. No personal data leaves the install. Telemetry is off by default.
- **Locale**: English (en-GB) first; every label comes from a dictionary so German, French, Spanish and Dutch can be added without code changes. Dates, numbers, currency and the working week come from company settings.
- **Money**: amounts are integers in minor units plus an ISO 4217 currency. GBP and EUR from day one.
- **Invoices**: VAT rates per line, reverse charge, multiple currencies. Data model ready for structured e-invoices (Peppol UBL); the export itself comes later.
- **WhatsApp**: opt-in only. Lead with web forms, email and Meta Lead Ads.

## Open decisions (build so either answer works)

| Decision | Default to build | How to keep it open |
| --- | --- | --- |
| **Product name**: Backbone, a qualified form, or a new name (the project is also called "SpineOS") | Code name `backbone` stays in crates, binaries and tables | The vendor name shown anywhere (login page, admin footer "Runs on ...", emails, PDFs, CLI help text) comes from `brand/vendor.toml` (`name`, `tagline`, `website`). Never hard-code "Backbone" in user-facing text |
| **Payroll scope**: calculate and export, or full statutory payroll (HMRC RTI and EU equivalents) | **Calculate and export**: pay items as formulas, monthly run, payslip preview, CSV export for the client's payroll provider | No tax filing, no HMRC or EU authority integration. Keep the export behind a `PayrollExport` format enum so a statutory module can be added later |
| Vendor colours (Ink, Bone, Signal) | Use them for the default theme only | Every colour comes from `brand/<kit>/tokens.toml` |

Record the answer as a decision record when the owner decides; then remove the row.

## Milestones

Sizes are rough guides for splitting work, not deadlines.

### M0. Workspace and CI

- Cargo workspace with crates `core`, `web`, `worker`, `cli`, `app` (the binary) and an empty `plugins/` folder, as laid out in [CODING.md](CODING.md).
- Tailwind + daisyUI 5 CSS build through `package.json` (CSS only, no JS framework).
- `docker compose up` gives Postgres 17 and the app on `localhost:8080`; `/healthz` returns 200.
- `deny.toml` with a licence allowlist (MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0, Unicode, OFL for fonts). AGPL, GPL, SSPL and proprietary are denied.
- `.env.example` with every variable the app reads.

**Done when**: CI runs fmt, clippy (`-D warnings`), tests and cargo-deny and is green; `scripts/check-layout.sh` passes; a fresh clone runs with three commands written in the README.

### M1. Core

- Persons, sign-in (Argon2id), server-side sessions in secure cookies, sign-out, password reset by email, TOTP for owner and admins. Expired and inactive-person reset requests are cleaned even when mail delivery is disabled.
- Roles, groups, capabilities, scopes (Own, Team, All), teams and managers.
- The action layer, events table, audit log, settings, as described in [CODING.md](CODING.md#the-action-layer).
- Plugin registry: manifests loaded at start-up, on/off per company stored in the database, capability list feeds the permission grid.
- Brand kit loader: `brand/<kit>/` builds the daisyUI theme and label dictionary; `backbone brand check` validates contrast (WCAG AA) and label lengths.
- i18n: label dictionary with en-GB complete; locale, timezone, currency and week start from company settings.
- GDPR basics: per-person data export (JSON + CSV zip), anonymise on erasure, consent records, retention setting per data type. Company-level Article 30 processing register is seeded at install, versioned, reviewable and exportable as CSV.
- First-run setup creates the owner. No default passwords anywhere.

**Done when**: a test signs in, a person without a capability gets 403 from both the screen and the action, every action writes exactly one audit entry, switching a plugin off removes its routes and menu, and an export zip for a person contains all their rows.

### M2. Admin console and shell

- App shell: sidebar from enabled plugins, top bar, mobile bottom bar, empty states, toasts, dark and light theme.
- Admin: people (invite, deactivate, remove), role cards, permission grid, groups, "view as" (read-only), plugin switches with dependency warnings, brand settings, activity log in sentences, GDPR tools page.

**Done when**: the owner can invite a person, give them a role, restrict a plugin for that role, see the change in "view as", and find all of it in the activity log, all on a 360 px wide screen.

### M3. My Work and Projects

- `my_work`: Today, This week, This month, Overdue; recurring duties creating tasks; team view for managers.
- `projects`: projects, tasks, checklists, comments, files (stored on a volume, served through a permission check), list, board and calendar views, time logs.

**Done when**: a recurring duty creates tasks on schedule, a task overdue by one day shows at the top of My Work and in the manager's team view, and board drag-and-drop works without a page reload.

### M4. Leads

- Pipelines with client-named stages, leads, sources, round-robin assignment, duplicate detection and merge, required next follow-up, contact log, Radar.
- Intake: Meta Lead Ads webhook (signature verified, lead fetched by id), signed web-form endpoint, CSV import with column mapping.

**Done when**: a Meta test lead reaches its owner's My Work within one minute, moving a lead without a next follow-up is refused with a plain message, and a duplicate by email or phone is flagged.

### M5. People and pay preparation

- Staff profiles, documents, attendance (web check-in and check-out), leave types, balances, requests and approvals (including a single-use approval link), holidays by country.
- Pay items as named formulas (own small formula language: numbers, variables, `+ - * /`, `min`, `max`, `round`, `if`), monthly run (draft, review, approve, lock), payslip preview PDF with workings, CSV export to the client's payroll provider.
- Salary, bank and ID fields encrypted at field level.

**Done when**: a fixture month calculates to the expected totals to the penny, a locked run cannot change, the formula parser rejects anything outside its grammar, and pay fields are unreadable in a raw database dump.

### M6. Finance

- Customers, estimates, invoices (numbering per company, VAT per line, reverse charge note, currency), recurring invoices, payments, overdue status, PDF with the client brand, email sending.

**Done when**: an estimate converts to an invoice, totals and VAT round correctly per line in GBP and EUR fixtures, an invoice number is never reused, and an issued invoice cannot be edited (only credited).

### M7. WhatsApp and Reports

- `whatsapp`: WhatsApp Cloud API settings (encrypted token), webhook (signature verified), opt-in records, approved templates, send template, reply in the 24-hour window, shared inbox linked to leads.
- `reports`: role dashboards; scheduled owner digests (daily, weekly, monthly) by email and, if switched on, WhatsApp.

**Done when**: a message to a number without opt-in is refused, an inbound message appears on the right lead, and the daily digest arrives with correct counts in a test.

### M8. Automation

- Rules as WHEN (event) / IF (conditions) / THEN (actions), built from dropdowns; templates; schedules; run history in plain words; dry run.

**Done when**: five template rules run against test events with correct run history, a rule can only call actions its creator is allowed to call, and a failing rule lands in the dead-letter list without blocking others.

### M9. Deploy, backup, rollback

- Multi-stage `deploy/Dockerfile`, `deploy/compose.yml` (app, db, Caddy), `deploy/install.sh` (idempotent), update with backup first, blue-green switch with health check, nightly encrypted `deploy/backup.sh backup`, weekly `deploy/backup.sh drill` and [disaster recovery](DEPLOYMENT.md#backups).

**Done when**: on a fresh VM, install finishes with HTTPS; an update to a version with a new migration keeps the previous version working against it; rolling back takes one command; a restore test passes.

### M10. Hardening

- Security headers and CSP, rate limits, lockout, CSRF origin checks, log redaction, dependency audit, load test (200 concurrent staff), accessibility check (axe) and Lighthouse on the main screens.

**Done when**: every control in [SECURITY.md](SECURITY.md) has a test or a written check, p95 page time is under 300 ms in the load test, and axe reports no serious issues.

## Definition of done for every PR

- Matches [CODING.md](CODING.md) conventions; CI green; no new warnings.
- New actions listed in [FUNCTIONS.md](FUNCTIONS.md); new terms in the glossary; new direction in a decision record.
- Tests for every action: allowed, refused, and the audit entry.
- No hard-coded brand, vendor name, colour or user-facing English outside the dictionary.
