<div align="center">

<!-- Reserve the logo slot for approved light and dark assets under docs/assets/. -->

# Backbone

**A private, white-label workspace for companies with 50 to 200 staff.**

Each company runs its own server, database and domain. A brand kit sets the name, logo, colours and wording.

[![CI](https://github.com/sourav12368/BackBone/actions/workflows/ci.yml/badge.svg)](https://github.com/sourav12368/BackBone/actions/workflows/ci.yml)
![Status](https://img.shields.io/badge/status-build%20phase-orange?style=flat-square)
[![License](https://img.shields.io/badge/license-proprietary-lightgrey?style=flat-square)](LICENSE)
![Database](https://img.shields.io/badge/PostgreSQL-17-blue?style=flat-square)

[Run locally](#run-locally) · [Try a brand kit](#check-a-brand-kit) · [Create the first owner](#first-owner) · [Explore the roadmap](#plugins-planned-for-v1) · [Read the runbook](docs/DEPLOYMENT.md)

</div>

[![Play the 21-second introduction to the Backbone product vision](docs/assets/intro-poster.jpg)](docs/assets/intro.mp4)

> [!NOTE]
> **Build phase.** You can enrol an owner, sign in with an authenticator, change regional settings, record consent and export personal data. The video shows the wider [product vision](docs/PRODUCT.md). The working name and payroll scope remain open decisions.

> [!IMPORTANT]
> **Production approval is pending.** Review the [go-live checklist](https://github.com/sourav12368/BackBone/issues/80) before planning an EU deployment. The [M1 audit](docs/audits/M1-nongdpr.md#status-after-the-follow-up-prs) tracks core evidence separately. Open issues include how the app identifies clients behind a proxy and how often a pending reset code can be replaced.

## Run locally

From a fresh checkout, use Docker Compose v2, Bash, OpenSSL and curl. On Windows, run the commands in Git Bash. Start in the repository root.

```bash
bash scripts/local-env.sh
docker compose up --build -d --wait --wait-timeout 120
curl --retry 10 --retry-connrefused -fsS -i http://localhost:8080/healthz
curl -fsS -i http://localhost:8080/readyz
```

Both probes should return HTTP 200. An empty `/healthz` response means the web server is running. `/readyz` also checks database access. Compose runs migrations and gives the app a restricted database role.

The first command creates a private `.env` and refuses to overwrite it. Keep it with the database volume. On later starts, skip that command. Use `docker compose down` to stop the services and retain the data.

**Upgrading an M0 checkout?** Keep the original `.env`. Only if `APP_DB_PASSWORD` is missing, append it once with `printf 'APP_DB_PASSWORD=%s\n' "$(openssl rand -hex 32)" >> .env`.

<details>
<summary>Native Rust development and database tests</summary>

Build the CSS with `npm ci` and `npm run build:css`. Provide the values described in [.env.example](.env.example) through the process environment.

| Setting | Local use |
| --- | --- |
| `DATABASE_URL` | Use a dedicated PostgreSQL 17 database. Use the migration account for setup and a restricted account for the web service. |
| `PUBLIC_ORIGIN` | Match the exact browser origin, such as `http://localhost:8080`, without a trailing slash. |
| `FIELD_KEY` | Keep the same 64-character hex key for enrolment, sign-in and recovery. |
| `LISTEN_ADDR` | Defaults to `127.0.0.1:8080` for native development. |

Run `cargo run -p backbone -- migrate`, apply the [app grants](deploy/init-app.sh) and start the server with `cargo run -p backbone`.

Use a disposable PostgreSQL instance with database creation privileges for `cargo test --workspace`. SQLx creates isolated test databases. After query changes, run `cargo sqlx prepare --workspace` against the migrated schema and commit the updated `.sqlx` files.

</details>

### Check a brand kit

Try changing the **My work** navigation label to **Today** without editing the application. With Rust installed, run this once from the repository root. It uses a new, Git-ignored directory and needs no database.

```bash
mkdir brand/demo &&
  cp -R brand/default/. brand/demo/ &&
  printf '\nplugin-my-work = "Today"\n' >> brand/demo/voice.toml &&
  BRAND_KIT=demo cargo run -p backbone -- brand check
```

Expect confirmation that the colour, label and logo checks passed. To use the kit in Compose, set `BRAND_KIT=demo` in your local `.env` and run `docker compose up -d --force-recreate app`. Restore `BRAND_KIT=default` and repeat the command to switch back.

| File | What it controls |
| --- | --- |
| `brand/vendor.toml` | Vendor identity shared by the kits on this install |
| `brand/demo/brand.toml` | Workspace name and font |
| `brand/demo/tokens.toml` | Six-digit hex colours and contrast |
| `brand/demo/voice.toml` | Navigation labels under `[labels]` |
| `brand/demo/logo.png` | Optional static PNG up to 512 KiB and 2048 × 512 pixels |

Compose mounts the kit read-only. The server provides [the theme](http://localhost:8080/assets/theme.css) and, when present, a sanitised logo at `/assets/logo.png`. See the [validation rules](docs/decisions/0020-runtime-brand-kit.md).

### First owner

Use a private terminal with alternate-screen support and session recording disabled. After migrations, run the setup command once.

```bash
docker compose run --rm migrate install
```

1. Enter the company and owner details and choose a password.
2. Add the displayed key to an authenticator and enter its current code.
3. Open [the sign-in page](http://localhost:8080/sign-in). Wait for the next code because setup consumed the previous one. After sign-in, open [regional settings](http://localhost:8080/settings/region) to verify the company defaults.

Setup creates one owner. Defaults are en-GB, Europe/London, GBP and Monday. For native setup use `cargo run -p backbone -- install` with the setup database account.

> [!WARNING]
> Keep the original `FIELD_KEY`. The local script generates it for a fresh install. For native and production use, store the 32 random bytes as 64 hex characters in the secret store, separately from the database. Losing this key makes enrolled authenticator seeds unreadable. Follow the [credential recovery runbook](docs/SECURITY.md#production-credential-custody-and-recovery).

Password reset email requires both `SMTP_RELAY` and `SMTP_FROM`. Without a relay the worker only cleans up expired or inactive requests. See [relay configuration](docs/decisions/0022-password-reset.md#relay-configuration).

## Sign in and set up an employee

### Administrator — invite a staff member

1. Check that the installation has a working email relay, a sender and the correct public site address. The worker uses `SMTP_RELAY`, `SMTP_FROM` and `PUBLIC_ORIGIN`.
2. Open **Admin → People** (`/admin/people`). In **Invite a staff member**, enter the person's name and work email. Choose **Send invite**. **Invited** means the request was queued. It does not confirm delivery.
3. Assign the appropriate role at `/admin/roles`. Activation does not grant permissions automatically. If a code expires or setup is interrupted, choose **Resend invitation** in People. This cancels the earlier code and any setup in progress.

### Employee — activate your account

1. Open the company link in the **Set up your account** email. Check that the domain belongs to your company. The path is `/accept-invite`. Use the newest invitation within 24 hours of issue.
2. Enter your work email and the separate **Invitation code** from the email. Choose **Continue**. The code works once.
3. In your authenticator app, add a time-based account using the **Authenticator setup key** shown on screen. Keep this key private. It is shown once. Finish within 15 minutes and before the invitation expires.
4. Enter the six-digit code from the app, choose a password of 15–256 characters and select **Activate account**. If you lose the setup page, ask the administrator to resend the invitation and set up the new key.

### Employee — sign in

1. Activation opens `/sign-in`. Wait for a fresh six-digit code because activation used the current one.
2. Enter your work email, password and fresh authenticator code. Choose **Sign in**. Employees land on `/menu`. People with full settings access land on regional settings and can open the menu from there.
3. For a forgotten password, open `/password-reset` and request a code. Use the email code within 15 minutes, a fresh authenticator code and a new password of 15–256 characters. Contact your administrator if you lost the authenticator.

### Administrator — check access and create the profile

1. At `/admin/roles` choose **Assign a role**, select the staff member and role, choose **Give role**, then **Apply role change**. Use **Start read-only preview** at `/admin/view-as` to check the person's menu.
2. For self-service, check **Open My work** and **Open staff profiles** at Own scope. Add **Check in and out** and **Ask for leave** only when needed. Attendance and leave permissions alone do not make People appear in the menu.
3. With People editing access, open **People → Staff → Add a staff profile** (`/app/people/staff/new`). Choose an active person in your scope who has no profile yet. Enter the job title, manager, country and first day. Use two uppercase letters for the country or leave it blank for the company default. Choose **Save profile**.
4. On the profile, choose **Set a leave balance**. Select a leave type and year, enter the allowance in days and choose **Save balance**. If there are no leave types, an authorised administrator can configure them at `/app/people/leave/settings`.

### First day as an employee

- Open **My work** (`/app/my_work`) to see assigned tasks. Overdue tasks come first.
- Open **People → Attendance** (`/app/people/attendance`). Choose **Check in** when you start and **Check out** when you finish. Times use the company's time zone.
- Open **People → Leave** (`/app/people/leave`). Check your balance, then choose **Ask for leave**, select the type, first and last days and choose **Send request**. Track approval under **Your requests**.
- If a page is missing, ask your administrator to check the enabled plugins and your role. If your leave balance is missing, ask your manager to check the allowance for the right year.

## Why Backbone

| Company need | What works today |
| --- | --- |
| Separate client data | Each company has its own install, database, credentials and brand kit. |
| Control access | The server checks permissions and scope. The owner can switch registered plugins on or off. |
| Trace changes | The action layer records events and audit entries in the same transaction as the change. |
| Handle privacy requests | Staff can export personal data. The core also supports consent, legal holds, erasure safeguards and retention settings. |

## Plugins planned for v1

The registry and switches exist. The following workflows describe the [planned business features](docs/PLUGINS.md). Admin tools belong to the core.

| Plugin | Planned workflow |
| --- | --- |
| ✅ My Work | See tasks, recurring duties and follow-ups due today, this week or this month, plus overdue work. |
| 📋 Projects | Organise tasks, checklists, files and time logs in list, board and calendar views. |
| 🎯 Leads | Collect leads from Meta, forms or CSV and flag overdue follow-ups. |
| 👥 People | Manage staff profiles, attendance, leave and scorecards. |
| 🧮 Payroll | Calculate pay from visible formulas and generate payslips. |
| 💬 WhatsApp | Manage opted-in conversations and send owner summaries through the official API. |
| 🧾 Finance | Issue estimates, recurring invoices and payment records. |
| ⚙️ Automation | Run scheduled and event-driven rules and inspect their history. |
| 📊 Reports | View role-specific dashboards and schedule email or WhatsApp digests. |

## How it fits together

The local stack exposes the app on loopback. The production configuration places Caddy in front of the app. Web requests and the reset worker share one Rust process.

```mermaid
flowchart LR
    Browser -->|HTTPS| Edge[Caddy]
    Edge --> Web
    subgraph App[One Rust process]
        Web[Axum and Leptos] --> Core[Permissions and actions]
        Worker[Reset worker] --> Core
    end
    Brand[Read-only brand kit] --> Web
    Core --> DB[(PostgreSQL 17)]
    Worker -. Optional .-> Relay[Private mail relay]
    DB --> Backup[Encrypted backup]
    Files[Brand and files] --> Backup
```

See [architecture](docs/ARCHITECTURE.md) and [deployment](docs/DEPLOYMENT.md) for the service boundaries, recovery targets and staging checks.

## How the work flows

Start with [AGENTS.md](AGENTS.md) and the [shared vocabulary](UBIQUITOUS_LANGUAGE.md). Coding agents then follow the [build order](docs/BUILD.md) and [coding conventions](docs/CODING.md). [Decision 0010](docs/decisions/0010-agent-builds-first-release.md) explains the v1 coding-agent arrangement.

```mermaid
flowchart LR
    Goal[Owner goal] --> Issue[Issue and acceptance criteria]
    Issue --> PR[One branch and PR]
    PR --> CI{Checks pass?}
    CI -->|No| PR
    CI -->|Yes| Review[Review and verification]
    Review --> Gate[Owner sign-off]
    Gate --> Stage[Staging and rollout waves]
```

| Role | Who | Responsible for |
| --- | --- | --- |
| Orchestrator | Claude | Issues, docs, verification, reporting |
| Writer | Antigravity | Code and tests, one issue per PR |
| Auditor | Codex | Review of every PR and the pre-launch audit |
| Gatekeeper | Owner | Milestone sign-off and merges |

GitHub issues and pull requests are the only record of work. See the [repository rules](docs/REPOSITORY.md).

## Stack

| Layer | Choice |
| --- | --- |
| Server | Rust, Axum on Tokio |
| Screens | Leptos, server-rendered |
| Styling | Tailwind CSS + daisyUI 5, one theme per brand |
| Data | PostgreSQL with SQLx |
| Jobs | In-process password reset worker and event history |
| PDFs | Typst is proposed for later milestones |
| Packaging | Docker Compose behind Caddy |

Rust, Axum, Leptos and PostgreSQL are accepted ([decision 0003](docs/decisions/0003-rust-axum-leptos-postgres.md)). See the [decision index](docs/decisions/README.md) for proposal status.

## Repository map

```
AGENTS.md                 rules for every agent and human (read first)
UBIQUITOUS_LANGUAGE.md    one meaning per word, in code and on screen
docs/                     product, architecture, plugins, functions, security, deployment, roadmap
docs/decisions/           decision records
.github/                  CI, PR and issue templates, CODEOWNERS (nothing else)
scripts/check-layout.sh   CI guard that keeps files in their place
crates/                   Rust app, core, CLI, web, worker and plugin manifests
brand/                    vendor identity and the default kit
migrations/               versioned PostgreSQL schema changes
deploy/                   Compose, installer, TLS, backups and monitoring
```

## Start here

The [roadmap](docs/ROADMAP.md) describes the milestones. [Release blockers](https://github.com/sourav12368/BackBone/issues/80) track deployment evidence.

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
