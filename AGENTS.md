# Backbone: agent context

Rules for every AI agent and human working in this repo. `CLAUDE.md` points here. Read this file, then [UBIQUITOUS_LANGUAGE.md](UBIQUITOUS_LANGUAGE.md), before changing anything.

## What this repo is

Backbone is a private, closed-source, white-label business OS for companies with 50 to 200 staff. One private install per client. See [docs/PRODUCT.md](docs/PRODUCT.md).

Current phase: **build**. Writers and fixers build v1 end to end from [docs/BUILD.md](docs/BUILD.md) (what, in which order) and [docs/CODING.md](docs/CODING.md) (how). See [decision 0010](docs/decisions/0010-agent-builds-first-release.md) and [decision 0030](docs/decisions/0030-milestone-workflow.md).

**Writers (`agy`) and fixers (`opencode`): start at [docs/BUILD.md](docs/BUILD.md).**

## Non-negotiable rules

1. **No copied code.** Never paste code, schemas or UI from Ever Gauzy, ToolJet, NocoBase, Metabase, Crater, Dolibarr, Teable or any AGPL/GPL project. Ideas are fine; code is not. Do not add AGPL, GPL, SSPL or proprietary dependencies. `cargo deny` enforces the allowlist.
2. **One action layer.** Every change to data is an action in `core::actions`: input validation, permission check, the write, an event, an audit entry, all in one transaction. Screens, the API, automations, workers and AI agents call actions. Nothing writes to the database around them.
3. **Permissions on the server.** Every read and every action checks the caller's permission and scope (own, team, all). Hiding a button is never a permission check.
4. **Plugins stay in their lane.** A plugin touches only its own tables and calls other plugins through their public actions and events. See [docs/PLUGINS.md](docs/PLUGINS.md).
5. **Brand comes from the brand kit only.** No company name, vendor name (not even "Backbone"), colour, logo or wording hard-coded outside `brand/`. Screen words come from the glossary and `voice.toml`.
6. **Migrations are expand then contract.** A migration must leave the database usable by the previous release. Removing or renaming a column happens in a later release.
7. **No secrets in the repo.** Use `.env` locally and the server's secret store in production. Never log secrets, tokens or personal data.
8. **No abstraction without a second use.** No traits, factories or layers "for later". (See FizzBuzz Enterprise Edition for what this prevents.)
9. **Plain words on screen.** Users are not technical. Every label, error and empty state says what happened and what to do next.

## Workflow

[Decision 0030](docs/decisions/0030-milestone-workflow.md) records the temporary workflow in effect since PR #120 merged.

| Role | Who | Does | May not |
| --- | --- | --- | --- |
| Orchestrator | Codex | Splits milestones into GitHub issues with acceptance criteria, assigns disjoint lanes, keeps docs current | Write feature code |
| Auditor & integrator | Claude | Independently reruns the local gate on the reviewed head, audits issue PRs for bugs, security and rule breaks, merges them into `milestone/M<n>`, writes `docs/audits/`, runs the pre-launch audit (proposed [decision 0040](docs/decisions/0040-claude-audits-and-integrates.md)) | Write feature code for PRs it audits |
| Writers (up to 3) | Antigravity (`agy`) | Takes one issue at a time in a disjoint lane and worktree (`issue-<n>-<slug>`), writes code and tests, passes the local gate, opens a draft PR targeting `milestone/M<n>` | Touch files outside its lane, merge anything, decide owner items |
| Fixer | `opencode` | Takes `bug` or `fix` issues, reproduces with a failing test first, fixes them, passes the local gate, opens a draft PR targeting `milestone/M<n>` | Add features or edit another agent's open branch |
| Milestone publisher | Claude (same session as auditor) | Verifies a finished `milestone/M<n>` (reruns the local gate, spot-checks the audit), merges `milestone/M<n>` into `main` with a merge commit when asked by the owner, cleans up merged branches | Run unattended |
| Gatekeeper | Owner | Decides stop-list items, M1 sign-off, irreversible actions, repository settings, billing, secrets, production deploys, final release | — |

- **Issue → milestone → `main`:** Every issue branch `issue-<n>-<slug>` must open as a draft PR targeting `milestone/M<n>` before audit and merge (retarget existing stacks to `milestone/M<n>` and merge in dependency order; keep each PR reviewable in 15 minutes). Claude audits independently and merges them there. When every milestone criterion is met, Claude or Codex opens one PR from `milestone/M<n>` to `main` (labelled `needs-claude`) with the milestone evidence block. Never commit directly to `main` (see [docs/REPOSITORY.md](docs/REPOSITORY.md)).
- **Stacked milestones and conflicts:** Work does not wait for Claude to merge `milestone/M<n>` into `main`; `milestone/M<n+1>` branches from `milestone/M<n>`'s head. Never rewrite history or force-push any branch (especially someone else's). For published milestones or changes requested by Claude on `milestone/M<n>`, carry fixes forward via a reviewed merge PR—never rebase published or shared branches. For conflicts on unpublished issue work, ask the later author to rebase their unpublished work onto a fresh branch from the updated target and regenerate `Cargo.lock` (`cargo build`) and `.sqlx/` (`cargo sqlx prepare --workspace -- --all-targets`).
- **Disjoint lanes:** Parallel `agy` writers touch only their assigned plugin (`crates/plugins/<id>/`, `migrations/<id>/`, and its docs). Shared `crates/core/` and `crates/web/` changes go through `lane:core` serially.
- **Temporary local gate (replaces blocked GitHub Actions):** GitHub Actions jobs fail with zero steps while billing is blocked; do not touch billing or rely on Actions. The writer runs the local gate in the worktree and pastes step exit codes and output tails from the head commit into the PR body; Claude independently reruns the local gate on the reviewed head before merging into `milestone/M<n>` and again on `milestone/M<n>` head before merging into `main`. Never skip, disable, or delete a test, and never use `--no-verify`.
- **Owner controls:** Never decide stop-list items (M1 sign-off, backup retention, `person_hold` export, `#90` background export design, ADR 0023, accepting ADR 0029 or 0030, product name/trademark, vendor colours, making the repo public or changing `LICENSE`). Label `blocked-owner`, ask one question with options, and move on. Never force-push, rewrite history, delete unmerged branches, touch repo settings, billing, secrets, production deploys, or use real personal data in fixtures. Production deploys only after owner sign-off.
- **Commit messages:** Imperative, under 72 characters, with `#<issue>` in the body.
- When you learn something every agent should know, add it here or to the right doc in the same PR.

## Where files go (enforced by CI)

`scripts/check-layout.sh` runs on every pull request and fails if a file is in the wrong place. If your file has no place below, stop and ask in the issue; do not invent a folder.

### Top level

Only these may exist at the repo root. Adding anything else needs an accepted decision record and an update to `scripts/check-layout.sh` in the same PR.

| Path | Holds |
| --- | --- |
| `README.md`, `AGENTS.md`, `CLAUDE.md`, `UBIQUITOUS_LANGUAGE.md`, `LICENSE` | Entry docs. `CLAUDE.md` only points to `AGENTS.md`; never put rules in it |
| `.gitignore`, `.editorconfig`, `.gitattributes`, `.dockerignore`, `.env.example` | Repo config |
| `.sqlx/` | SQLx offline query data (generated by `cargo sqlx prepare`) |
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
| `docs/PRODUCT.md`, `ARCHITECTURE.md`, `PLUGINS.md`, `FUNCTIONS.md`, `SECURITY.md`, `DEPLOYMENT.md`, `ROADMAP.md`, `REFERENCES.md`, `REPOSITORY.md`, `BUILD.md`, `CODING.md` | The living docs. Update them; do not create parallel versions (`ARCHITECTURE_v2.md`, `NEW_PLAN.md`) |
| `docs/decisions/NNNN-slug.md` | Decision records (copy `0000-template.md`) |
| `docs/audits/M<n>-<area>.md` | Written audits of a milestone against its definition of done: verdicts, severity, `file:line` evidence and a fix for each finding. A reviewed deliverable, not agent scratch work |
| `docs/advisor/LOG.md` | Numbered architecture questions, advice and decisions. No transcripts or sensitive data |
| `docs/design/` | Design-phase material: prototypes, data model, permission grid, screen specs |
| `docs/plugins/<plugin>.md` | One deeper spec per plugin, when `PLUGINS.md` is not enough |
| `docs/assets/` | Images used by docs and the README, such as the Backbone logo and the intro video (`svg`, `png`, `webp`, `jpg`, `mp4`; keep each file under 5 MB, see [decision 0028](docs/decisions/0028-intro-video-in-repo.md)). Client logos go in `brand/` |

### Code (planned)

```
crates/
  app/           # the one binary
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
- Folders with spaces in their names, and doc files with `final`, `copy`, `old` or `v2` in the name.

## Commands

Run the temporary local gate from the worktree (requires local PostgreSQL 16/17 reachable via `DATABASE_URL` with migrations applied):

```
scripts/check-layout.sh
cargo fmt --check
cargo build --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
SQLX_OFFLINE=false cargo test --workspace
cargo sqlx prepare --workspace --check -- --all-targets   # when any sqlx query changed
target/debug/backbone brand check
```

## Docs to keep current

- [docs/FUNCTIONS.md](docs/FUNCTIONS.md) for every new or changed action
- [docs/decisions/](docs/decisions/README.md) for every decision that changes direction
- [UBIQUITOUS_LANGUAGE.md](UBIQUITOUS_LANGUAGE.md) for every new term
