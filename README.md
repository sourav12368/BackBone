<div align="center">

<!-- Logo slot: add docs/assets/logo.svg (and logo-dark.svg) from the brand identity work, then replace this comment with:
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
  <img src="docs/assets/logo.svg" alt="Backbone" height="72">
</picture>
-->

# Backbone

**The business OS a company runs on.**

Projects, daily work, HR and payroll, leads, WhatsApp, invoices and automation in one fast, private, white-label app.

[![CI](https://github.com/sourav12368/BackBone/actions/workflows/ci.yml/badge.svg)](https://github.com/sourav12368/BackBone/actions/workflows/ci.yml)
![Status](https://img.shields.io/badge/status-build%20phase-orange?style=flat-square)
![License](https://img.shields.io/badge/license-proprietary-lightgrey?style=flat-square)
![For](https://img.shields.io/badge/for-50%E2%80%93200%20staff-blue?style=flat-square)

![Rust](https://img.shields.io/badge/rust-%23000000.svg?style=for-the-badge&logo=rust&logoColor=white)
![Postgres](https://img.shields.io/badge/postgres-%23316192.svg?style=for-the-badge&logo=postgresql&logoColor=white)
![TailwindCSS](https://img.shields.io/badge/tailwindcss-%2338B2AC.svg?style=for-the-badge&logo=tailwind-css&logoColor=white)
![DaisyUI](https://img.shields.io/badge/daisyui-%235A0EF8.svg?style=for-the-badge&logo=daisyui&logoColor=white)
![Docker](https://img.shields.io/badge/docker-%230db7ed.svg?style=for-the-badge&logo=docker&logoColor=white)
![WhatsApp](https://img.shields.io/badge/WhatsApp-%2325D366.svg?style=for-the-badge&logo=whatsapp&logoColor=white)
![Meta](https://img.shields.io/badge/Meta-%230467DF.svg?style=for-the-badge&logo=Meta&logoColor=white)

[Product](docs/PRODUCT.md) · [Architecture](docs/ARCHITECTURE.md) · [Plugins](docs/PLUGINS.md) · [Roadmap](docs/ROADMAP.md) · [Decisions](docs/decisions/README.md) · [Agent rules](AGENTS.md)

</div>

[![Backbone in 21 seconds. Select to play the intro video.](docs/assets/intro-poster.jpg)](docs/assets/intro.mp4)

> [!NOTE]
> **Build phase.** v1 is being built by a coding agent from [docs/BUILD.md](docs/BUILD.md). The working name "Backbone" and the payroll scope are still open decisions.

> [!IMPORTANT]
> **Coding agent, start here:** [AGENTS.md](AGENTS.md) for the rules, then [docs/BUILD.md](docs/BUILD.md) for milestones M0 to M10 and their definition of done, then [docs/CODING.md](docs/CODING.md) for the workspace layout, action layer, data model and conventions. Build the milestones in order, one pull request each.

## Run locally

From a fresh checkout with Docker Compose v2, Bash and OpenSSL, run these commands at the repository root. On Windows use Git Bash.

```bash
bash scripts/local-env.sh
docker compose up --build -d --wait
curl --retry 10 --retry-connrefused -fsS -i http://localhost:8080/healthz
```

Expect HTTP 200 and an empty body. Compose waits for Postgres 17 before starting the app. The probe checks HTTP liveness only. The first command creates a private `.env` and refuses to overwrite it. Keep it with the local database volume. Use `docker compose down` to stop both services and keep the volume.

Compose runs migrations and grants the HTTP service limited database access. Check `/readyz` for database availability. When upgrading an M0 checkout, keep the original `.env` and append a new password with `printf 'APP_DB_PASSWORD=%s\n' "$(openssl rand -hex 32)" >> .env` once.

To build CSS separately, run `npm ci` then `npm run build:css`. For native development set `PUBLIC_ORIGIN` to the exact browser origin without a trailing slash (HTTPS or local http://localhost:8080), supply `FIELD_KEY` as described below and set `DATABASE_URL` to a dedicated local PostgreSQL 17 database, then run `cargo run -- migrate` and `cargo run -p backbone`. The binary reads `LISTEN_ADDR` from the process environment and defaults to loopback.

Use a disposable PostgreSQL instance with database creation privileges for `cargo test --workspace`. SQLx creates isolated databases for action tests. After query changes, run `cargo sqlx prepare --workspace` against the migrated schema and commit the updated `.sqlx` files.

### Check a brand kit

Run `cargo run -- brand check` from the repository root. No database is needed. Copy `brand/default/` to a local directory under `brand/` and set `BRAND_KIT` to that directory name. Client directories are ignored by Git. Set the vendor identity in `brand/vendor.toml` for your installation.

Use six-digit hex colours in `tokens.toml`. In `voice.toml`, add a line such as `plugin-my-work = "Today"` under `[labels]` to override a navigation label. An optional static `logo.png` can be up to 512 KiB and 2048 by 512 pixels. See [the validation rules](docs/decisions/0020-runtime-brand-kit.md).

Compose mounts the kit directory read-only. Run `docker compose up -d --force-recreate app` to reload a changed kit. The server exposes the theme at `/assets/theme.css` and an optional sanitised logo at `/assets/logo.png`.

### First owner

Use a private interactive terminal with alternate-screen support and no session recording. The local environment script generates `FIELD_KEY` for fresh Compose installs. For an existing owner, keep the original key. For native or production installs supply `FIELD_KEY` through a secret manager as 32 randomly generated bytes encoded as 64 hex characters. Keep the same key securely outside the database for future sign-ins and restores. Losing it makes the encrypted authenticator seed unreadable.

After migrations, run `docker compose run --rm migrate install` or run `cargo run -- install` with a native setup database account. Enter the company and owner details, choose a password and add the displayed key to an authenticator. Enter its current code to complete setup. Only one owner can be created this way. The defaults are en-GB, Europe/London, GBP and Monday.

## Why Backbone

| | |
| --- | --- |
| 🧩 **One core, many plugins** | The core is the database, sign-in, people, permissions, audit log and app shell. Every feature is a plugin the super admin switches on or off per company, role or person. |
| 🎨 **White-label** | Each client gets Backbone in its own name, logo, colours and wording, from one brand kit folder. |
| 🔒 **One private install per client** | Own server, own database. Data never mixes, and updates roll out and roll back one client at a time. |
| 📱 **Built for non-technical staff** | One main action per screen, plain words, big touch targets, works one-handed on a 360 px phone. |
| ⚡ **Fast and safe** | Rust server, PostgreSQL, server-rendered pages under 200 KB, encrypted sensitive fields, append-only audit log, tested backups. |

## Plugins planned for v1

| Plugin | What it does |
| --- | --- |
| ✅ **My Work** | Each person's Today, This week, This month and Overdue, merged from tasks, recurring duties and follow-ups |
| 📋 **Projects** | Projects, tasks, checklists, files; list, board and calendar views; time logging |
| 🎯 **Leads (CRM)** | Meta Lead Ads, web forms and CSV intake; pipelines with your own stages; required next follow-up; Radar of leads going cold |
| 👥 **People (HRM)** | Profiles, attendance, leave, salary items as readable formulas, monthly payroll, payslip PDFs, scorecard |
| 💬 **WhatsApp** | Official Business API: owner summaries, opted-in CRM messaging, shared inbox |
| 🧾 **Finance** | Invoices and estimates, recurring invoices, payment tracking |
| ⚙️ **Automation** | WHEN / IF / THEN rules from dropdowns, templates, schedules, run history |
| 📊 **Reports** | Role dashboards, scheduled email and WhatsApp digests |
| 🛡️ **Admin** | Plugins, users, roles, permission grid, "view as", brand kit, audit log |

## How it fits together

```mermaid
flowchart LR
    U["Staff on phone, tablet, PC"] --> P["Caddy (HTTPS)"]
    M["Meta Lead Ads"] --> P
    W["WhatsApp Cloud API"] --> P
    P --> B
    subgraph B["Backbone (one Rust binary)"]
        direction TB
        C["Core: auth, people, roles, permissions, actions, events, audit"]
        PL["Plugins: My Work, Projects, Leads, People, Payroll, WhatsApp, Finance, Automation, Reports"]
        WK["Workers: events, schedules, outbound messages"]
        PL --> C
        WK --> C
    end
    B --> DB[("PostgreSQL")]
    DB --> BK["Nightly encrypted backup"]
```

Details and reasons: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## How the work flows

```mermaid
flowchart LR
    O(["Owner"]) -->|goal| C["Claude: plans, writes the issue"]
    C -->|issue with acceptance criteria| A["Antigravity: writes code on issue-n-slug"]
    A -->|pull request| CI{"CI: layout, fmt, clippy, tests, deny"}
    CI -->|green| X["Codex: reviews and audits"]
    X -->|findings fixed| V["Claude: checks acceptance criteria"]
    V --> G(["Owner: approves and merges"])
    G -->|milestone gate| S["Staging, then clients in waves"]
```

| Role | Who | Responsible for |
| --- | --- | --- |
| Orchestrator | Claude | Issues, docs, verification, reporting |
| Writer | Antigravity | Code and tests, one issue per PR |
| Auditor | Codex | Review of every PR and the pre-launch audit |
| Gatekeeper | Owner | Milestone sign-off and merges |

GitHub issues and pull requests are the only record of work. Rules: [AGENTS.md](AGENTS.md).

## Stack

| Layer | Choice |
| --- | --- |
| Server | Rust, Axum on Tokio |
| Screens | Leptos, server-rendered |
| Styling | Tailwind CSS + daisyUI 5, one theme per brand |
| Data | PostgreSQL with SQLx |
| Jobs | Event table and in-process workers |
| PDFs | Typst |
| Packaging | Docker Compose behind Caddy |

Rust, Axum, Leptos and PostgreSQL are accepted ([decision 0003](docs/decisions/0003-rust-axum-leptos-postgres.md)). The rest are design-phase proposals.

## Repository map

```
AGENTS.md                 rules for every agent and human (read first)
UBIQUITOUS_LANGUAGE.md    one meaning per word, in code and on screen
docs/                     product, architecture, plugins, functions, security, deployment, roadmap
docs/decisions/           decision records
.github/                  CI, PR and issue templates, CODEOWNERS (nothing else)
scripts/check-layout.sh   CI guard that keeps files in their place
crates/ brand/ migrations/ deploy/    planned, see AGENTS.md
```

## Start here

| If you are... | Read |
| --- | --- |
| The coding agent building v1 | [docs/BUILD.md](docs/BUILD.md), then [docs/CODING.md](docs/CODING.md) |
| An AI agent or new developer | [AGENTS.md](AGENTS.md), then [UBIQUITOUS_LANGUAGE.md](UBIQUITOUS_LANGUAGE.md) |
| Reviewing the product | [docs/PRODUCT.md](docs/PRODUCT.md) |
| Reviewing the design | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/PLUGINS.md](docs/PLUGINS.md) |
| Auditing security | [docs/SECURITY.md](docs/SECURITY.md) |
| Looking for a function | [docs/FUNCTIONS.md](docs/FUNCTIONS.md) |
| Running production | [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) |
| Changing repo settings or merging | [docs/REPOSITORY.md](docs/REPOSITORY.md) |
| Asking "why was this chosen?" | [docs/decisions/](docs/decisions/README.md) |
| Looking at what inspired it | [docs/REFERENCES.md](docs/REFERENCES.md) |

## License

Proprietary and confidential. All rights reserved. See [LICENSE](LICENSE).

<div align="center"><sub>Badges from <a href="https://github.com/Ileriayo/markdown-badges">markdown-badges</a>, icons from <a href="https://github.com/simple-icons/simple-icons">Simple Icons</a>.</sub></div>
