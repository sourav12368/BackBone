# Backbone

**The business OS a company runs on.** Backbone is a private, white-label operating system for companies with 50 to 200 staff. It brings projects, daily work, HR and payroll, leads and follow-ups, WhatsApp messaging, invoicing and automation into one fast web app that works on any phone, tablet or computer.

> Status: **design phase.** No application code exists yet. This repo holds the plan, the architecture and the rules every contributor (human or AI agent) follows. Code starts after the design gate (see [docs/ROADMAP.md](docs/ROADMAP.md)).

## What Backbone is

- **One core, many plugins.** The core is the database, sign-in, people, permissions, audit log and the app shell (the "workstation"). Every feature, from Leads to Payroll, is a plugin that a super admin switches on or off per company, role or person from a GUI.
- **White-label.** Each client gets Backbone in its own brand: name, logo, colours, fonts and wording, all from one brand kit folder.
- **One private install per client.** Each client runs on its own server and database, so data never mixes and an update can be rolled out and rolled back one client at a time.
- **Built for non-technical staff.** One main action per screen, plain words, big touch targets, works one-handed on a 360 px phone.
- **Fast and safe.** Rust on the server, PostgreSQL for data, server-rendered pages under 200 KB, encrypted sensitive fields, an append-only audit log, tested backups and one-step rollback.

## Plugins planned for v1

| Plugin | What it does |
| --- | --- |
| My Work | Each person's Today, This week, This month and Overdue, merged from tasks, recurring duties and follow-ups |
| Projects | Projects, tasks, checklists, comments, files, list, board and calendar views, time logging |
| Leads (CRM) | Lead intake from Meta Lead Ads, web forms and CSV, pipelines with your own stage names, required next follow-up, Radar of leads going cold |
| People (HRM) | Profiles, attendance, leave, salary items as readable formulas, monthly payroll run, payslip PDFs, work scorecard |
| WhatsApp | Official WhatsApp Business API: owner summaries (daily, weekly, monthly), opted-in CRM messaging, shared inbox |
| Finance | Invoice and estimate generator, recurring invoices, payment tracking |
| Automation | WHEN / IF / THEN rules from dropdowns, templates, schedules, run history |
| Reports | Role dashboards, scheduled email and WhatsApp digests |
| Admin | Super-admin console: plugins, users, roles, permission grid, "view as", brand kit, audit log |

## Stack

Rust (Axum on Tokio) · Leptos server-rendered screens · Tailwind CSS with daisyUI 5 themes · PostgreSQL with SQLx · event table and in-process workers · Typst for PDFs · Caddy · Docker Compose. Details and reasons: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Read this first

| If you are... | Start with |
| --- | --- |
| An AI agent or new developer | [AGENTS.md](AGENTS.md), then [UBIQUITOUS_LANGUAGE.md](UBIQUITOUS_LANGUAGE.md) |
| Reviewing the product | [docs/PRODUCT.md](docs/PRODUCT.md) |
| Reviewing the design | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/PLUGINS.md](docs/PLUGINS.md) |
| Auditing security | [docs/SECURITY.md](docs/SECURITY.md) |
| Looking for a function | [docs/FUNCTIONS.md](docs/FUNCTIONS.md) |
| Running production | [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) |
| Changing repo settings or merging | [docs/REPOSITORY.md](docs/REPOSITORY.md) |
| Asking "why was this chosen?" | [docs/decisions/](docs/decisions/README.md) |
| Looking at what inspired it | [docs/REFERENCES.md](docs/REFERENCES.md) |

## How the work is done

Claude plans and orchestrates, Antigravity writes code, Codex reviews and audits, and the owner signs off at each milestone gate. GitHub issues and pull requests are the single shared record. See [AGENTS.md](AGENTS.md#workflow).

## License

Proprietary and confidential. All rights reserved. See [LICENSE](LICENSE). Do not copy code from AGPL or GPL projects into this repo, and do not add dependencies under those licenses.
