# Backbone: agent context

Rules for every AI agent and human working in this repo. `CLAUDE.md` points here. Read this file, then [UBIQUITOUS_LANGUAGE.md](UBIQUITOUS_LANGUAGE.md), before changing anything.

## What this repo is

Backbone is a private, closed-source, white-label business OS for companies with 50 to 200 staff. One private install per client. See [docs/PRODUCT.md](docs/PRODUCT.md).

Current phase: **design**. Do not write application code until the design gate in [docs/ROADMAP.md](docs/ROADMAP.md) is signed off.

## Non-negotiable rules

1. **No copied code.** Never paste code, schemas or UI from Ever Gauzy, ToolJet, NocoBase, Metabase, Crater, Dolibarr, Teable or any AGPL/GPL project. Ideas are fine; code is not. Do not add AGPL, GPL, SSPL or proprietary dependencies. `cargo deny` enforces the allowlist.
2. **One action layer.** Every change to data is an action in `core::actions`: input validation, permission check, the write, an event, an audit entry, all in one transaction. Screens, the API, automations, workers and AI agents call actions. Nothing writes to the database around them.
3. **Permissions on the server.** Every read and every action checks the caller's permission and scope (own, team, all). Hiding a button is never a permission check.
4. **Plugins stay in their lane.** A plugin touches only its own tables and calls other plugins through their public actions and events. See [docs/PLUGINS.md](docs/PLUGINS.md).
5. **Brand comes from the brand kit only.** No company name, colour, logo or wording hard-coded outside `brand/`. Screen words come from the glossary and `voice.toml`.
6. **Migrations are expand then contract.** A migration must leave the database usable by the previous release. Removing or renaming a column happens in a later release.
7. **No secrets in the repo.** Use `.env` locally and the server's secret store in production. Never log secrets, tokens or personal data.
8. **No abstraction without a second use.** No traits, factories or layers "for later". (See FizzBuzz Enterprise Edition for what this prevents.)
9. **Plain words on screen.** Users are not technical. Every label, error and empty state says what happened and what to do next.

## Workflow

| Role | Who | Does |
| --- | --- | --- |
| Orchestrator | Claude | Splits milestones into small GitHub issues with acceptance criteria, keeps docs current, verifies finished work, reports to the owner |
| Writer | Antigravity | Takes one issue, works on a branch named `issue-<n>-<slug>`, writes code and tests, opens a PR using the template |
| Auditor | Codex | Reviews every PR for bugs, security and rule breaks; runs the full audit before go-live; does not write feature code |
| Gatekeeper | Owner | Signs off milestone gates and anything that cannot be undone |

- One issue per PR. Keep PRs small enough to review in 15 minutes.
- CI must be green before review. Codex approval and Claude's verification before merge. Production deploys only after the owner's gate sign-off.
- Branch names: `issue-<n>-<slug>`. Never commit to `main` directly; `main` is protected (see [docs/REPOSITORY.md](docs/REPOSITORY.md)).
- Commit messages: imperative, under 72 characters, with `#<issue>` in the body.
- When you learn something every agent should know, add it here or to the right doc in the same PR.

## Where files go (enforced by CI)

`scripts/check-layout.sh` runs on every pull request and fails if a file is in the wrong place. If your file has no place below, stop and ask in the issue; do not invent a folder.

### Top level

Only these may exist at the repo root. Adding anything else needs an accepted decision record and an update to `scripts/check-layout.sh` in the same PR.

| Path | Holds |
| --- | --- |
| `README.md`, `AGENTS.md`, `CLAUDE.md`, `UBIQUITOUS_LANGUAGE.md`, `LICENSE` | Entry docs. `CLAUDE.md` only points to `AGENTS.md`; never put rules in it |
| `.gitignore`, `.editorconfig`, `.gitattributes` | Repo config |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`, `clippy.toml` | Rust workspace config (once code exists) |
| `package.json`, `package-lock.json`, `tailwind.config.*` | CSS build only (Tailwind and daisyUI). No JavaScript framework |
| `crates/` | All Rust code (see below) |
| `brand/` | Brand kits only |
| `migrations/` | SQL migrations, one folder per plugin |
| `deploy/` | Docker Compose, Caddy, install, update and backup scripts |
| `scripts/` | Developer and CI helper scripts |
| `docs/` | All other documentation |
| `.github/` | GitHub config only (see below) |

### `.github/` is for GitHub config only

Allowed: `workflows/*.yml`, `ISSUE_TEMPLATE/*.yml`, `pull_request_template.md`, `CODEOWNERS`, `dependabot.yml`. Nothing else.

Never put docs, plans, reports, prompts, agent notes, task lists, audit output or scripts in `.github/`. Those go in `docs/` (or nowhere, see below).

### `docs/`

| Path | Holds |
| --- | --- |
| `docs/PRODUCT.md`, `ARCHITECTURE.md`, `PLUGINS.md`, `FUNCTIONS.md`, `SECURITY.md`, `DEPLOYMENT.md`, `ROADMAP.md`, `REFERENCES.md`, `REPOSITORY.md` | The living docs. Update them; do not create parallel versions (`ARCHITECTURE_v2.md`, `NEW_PLAN.md`) |
| `docs/decisions/NNNN-slug.md` | Decision records (copy `0000-template.md`) |
| `docs/design/` | Design-phase material: prototypes, data model, permission grid, screen specs |
| `docs/plugins/<plugin>.md` | One deeper spec per plugin, when `PLUGINS.md` is not enough |
| `docs/assets/` | Images used by docs and the README, such as the Backbone logo (`svg`, `png`, `webp`). Client logos go in `brand/` |

### Code (planned)

```
crates/
  core/          # shell, auth, sessions, people, roles, permissions, actions, events, audit, settings
  plugins/<id>/  # my_work, projects, leads, people, payroll, whatsapp, finance, automation, reports
  web/           # Axum server, Leptos screens, routing, assets
  worker/        # event processing, schedules, outbound messages (same binary)
  cli/           # backbone install | migrate | backup | restore | brand check | plugin list
brand/<kit>/     # brand.toml, tokens.toml, voice.toml, logos
migrations/<plugin>/
deploy/
```

Tests live next to the code they test (`#[cfg(test)]` modules, or `crates/<crate>/tests/`). There is no top-level `tests/` folder.

### What never gets committed

- Agent scratch work: session logs, chat transcripts, prompts, "handover", "report", "audit-output", "TODO" or "notes" files. Put work status in the GitHub issue or PR instead.
- Build output (`target/`, `node_modules/`, compiled CSS), local databases, backups, `.env` files, keys, certificates.
- Copies of other projects' code, even "for reference".
- Files with spaces or capitals in folder names, or with `final`, `copy`, `old`, `new`, `v2` in the name.

## Commands

```
scripts/check-layout.sh                  # works now
# once code exists:
cargo fmt --check && cargo clippy -- -D warnings && cargo test
cargo deny check
backbone brand check
```

## Docs to keep current

- [docs/FUNCTIONS.md](docs/FUNCTIONS.md) for every new or changed action
- [docs/decisions/](docs/decisions/README.md) for every decision that changes direction
- [UBIQUITOUS_LANGUAGE.md](UBIQUITOUS_LANGUAGE.md) for every new term
