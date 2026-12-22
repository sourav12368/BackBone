# Coding architecture

How Backbone's code is organised and written. [BUILD.md](BUILD.md) says what to build in which order; this file says how. Where this file and your habits disagree, this file wins. Where this file is silent, choose the simplest thing and note it in the PR.

## Workspace

```
Cargo.toml                 # workspace; shared dependency versions
crates/
  app/                     # the one binary: starts web + worker, runs CLI subcommands
  core/
    src/
      actions/             # Action trait, runner (tx + authorize + event + audit)
      auth/                # passwords, sessions, TOTP, reset
      access/              # roles, groups, capabilities, scopes, teams
      audit/  events/  settings/  brand/  i18n/  gdpr/  files/  crypto/
      plugin/              # manifest loading, registry, on/off state
      db.rs  error.rs  ctx.rs  money.rs  lib.rs
  web/
    src/                   # Axum router, middleware, Leptos shell and shared components
    style/                 # Tailwind input CSS; daisyUI theme generated from brand tokens
    locales/en-GB.ftl      # label dictionary (Fluent); more locales added as files
  worker/                  # event consumer, scheduler, outbound email and WhatsApp
  cli/                     # install | migrate | backup | restore | brand check | plugin list
  plugins/
    my_work/  projects/  leads/  people/  payroll/  finance/  whatsapp/  reports/  automation/
      plugin.toml          # manifest (see PLUGINS.md)
      src/
        actions.rs         # this plugin's actions
        queries.rs         # reads, always scoped
        models.rs          # row structs and enums
        screens/           # Leptos components and routes
        handlers.rs        # event handlers
        lib.rs             # register(&mut Registry)
      tests/
migrations/<plugin>/NNNN_description.sql
brand/default/             # vendor default kit; client kits are added per install, not committed
deploy/
```

A plugin crate depends on `core` and on nothing else in `crates/plugins/`. Cross-plugin calls go through `core::actions::call("leads.followup_set", input)` or through events.

## Stack and key crates

| Need | Use |
| --- | --- |
| HTTP | `axum`, `tower`, `tower-http` |
| Screens | `leptos` (SSR, islands only where a screen needs interactivity), `leptos_axum` |
| Database | `sqlx` (Postgres, compile-time checked queries, offline data in `.sqlx/`) |
| Ids | `uuid` v7 |
| Time | `time` (UTC in the database, company timezone on screen) |
| Passwords and TOTP | `argon2`, `totp-rs` |
| Field encryption | `chacha20poly1305` with the key from the environment, never from the database |
| Labels | `fluent` |
| PDFs | Use Krilla with bundled typst-assets fonts for the breach register only ([0035](decisions/0035-register-pdf.md)). Reconsider Typst as a library before adding other document types. |
| Email | `lettre` |
| Errors | `thiserror` in libraries, `anyhow` only in `app` and `cli` |
| Logs | `tracing` with a redaction layer |

Add a crate only when the standard library or a crate above cannot do the job, and check its licence against `deny.toml`.

## The action layer

Every change goes through one runner:

```rust
pub trait Action {
    const NAME: &'static str;            // "leads.stage_move"
    const CAPABILITY: Capability;        // leads.edit
    const AUTHORITY: AuthorityKind;      // session, self session, install, reset, ...
    type Input: DeserializeOwned + Validate;
    type Output: Serialize;

    async fn authorize(ctx: &Ctx, input: &Self::Input, tx: &mut Tx) -> Result<Scope, Denied>;
    async fn execute(ctx: &Ctx, input: Self::Input, tx: &mut Tx) -> Result<(Self::Output, Vec<Event>), ActionError>;
}
```

The runner establishes the caller from the authority the action declares. It never matches the action name: a renamed action cannot change who may run it, and a declared authority that the entry point does not provide is refused before validation and before any write.

`core::actions::run::<A>(ctx, input)` opens a transaction, validates, authorizes, executes, writes the events and one audit entry, then commits. Screens, JSON endpoints, automation rules, the worker and the CLI all call `run`. Nothing else writes to the database. A plugin that switched off makes `run` return `PluginDisabled`.

Resolve grants using [0018](decisions/0018-scope-precedence.md). Reads go through query functions that take `&Ctx` and apply the caller's scope (`Own`: `owner_id = ctx.person_id`; `Team`: owner in the caller's teams; `All`). Sensitive tables (pay, personal documents) also have Postgres row-level security keyed on a session variable set per transaction.

## Data model outline

Every table: `id uuid primary key` (v7), `created_at timestamptz`, `updated_at timestamptz`, `created_by uuid`. Plugin tables are prefixed with the plugin id. Money is `bigint` minor units plus `char(3)` currency. Encrypted columns are `bytea` and end in `_enc`.

| Area | Tables (main columns) |
| --- | --- |
| Core | `company` (name, locale, timezone, currency, week_start, country), `brand_override` (display_name, accent_colour, logo_png, logo_removed), `person` (name, email, status, locale), `credential`, `session`, `totp`, `team` (manager_id, archived), `team_member`, `role`, `role_grant` (role, capability, scope), `role_deny` (role, capability, source), `group`, `group_member`, `group_grant`, `person_grant`, `person_role`, `plugin_state` (plugin, enabled), `setting` (key, value jsonb), `event` (kind, subject, payload, created_at, processed_at, attempts, error), `audit_entry` (actor, action, subject, before, after, at; append-only), `file` (path, mime, size, owner), `consent` (subject, purpose, source, given_at, withdrawn_at), `retention_rule` |
| my_work | `my_work_duty` (title, rrule, assignee, next_run), `my_work_task` (title, due_at, assignee, status, source_kind, source_id) |
| projects | `projects_project`, `projects_member`, `projects_task` (my_work task link), `projects_checklist_item`, `projects_comment`, `projects_time_log`, `projects_attachment` |
| leads | `leads_pipeline`, `leads_stage` (name, position, is_won, is_lost), `leads_lead` (name, email, phone, company, source, owner, stage, next_followup_at, value), `leads_followup`, `leads_contact_log`, `leads_source_token` |
| people | `people_employee` (person, job_title, manager, start_date, salary_enc, bank_enc, id_number_enc), `people_document`, `people_attendance`, `people_leave_type`, `people_leave_balance`, `people_leave_request`, `people_holiday` (country, date) |
| payroll | `payroll_pay_item` (name, formula, kind), `payroll_assignment`, `payroll_run` (month, status), `payroll_payslip` (employee, lines jsonb with workings, totals) |
| finance | `finance_customer`, `finance_tax_rate`, `finance_estimate`, `finance_invoice` (number, status, currency, issued_at, due_at, reverse_charge), `finance_invoice_line` (qty, unit_price, tax_rate, totals), `finance_payment`, `finance_recurring` |
| whatsapp | `whatsapp_account` (phone_id, token_enc), `whatsapp_optin`, `whatsapp_template`, `whatsapp_conversation`, `whatsapp_message` |
| reports | `reports_digest` (schedule, channel, recipients), `reports_saved_view` |
| automation | `automation_rule` (when_event, conditions jsonb, actions jsonb, enabled), `automation_run` (rule, event, result, message) |

Exact columns are decided in each milestone's migration; keep this table in step.

## Conventions

- **Naming**: code names from the glossary only (`Lead`, never `Contact` or `Deal`). Action names `plugin.verb_noun`. Event names `noun.past_verb`.
- **Errors**: actions return typed errors with a label key; the screen shows the translated message. Never show a raw error to a user.
- **Screens**: server-rendered first. Use islands only for drag-and-drop, live search and the permission grid. daisyUI classes only; no inline colours. One main action per screen. Must work at 360 px.
- **Labels**: every user-facing string is a Fluent key. The vendor name is `{ $vendor }` from `brand/vendor.toml`.
- **Time and money**: store UTC and minor units; convert at the edge. Never use floats for money.
- **Migrations**: plain SQL, forward only, expand then contract. One folder per plugin, applied in dependency order.
- **Tests**: unit tests beside the code; integration tests per crate in `tests/` against a real Postgres (testcontainers or the CI service). Each action has allowed, refused and audit tests.
- **HTTP tests**: `crates/web/src/http_tests.rs` drives the real router over a real database with `tower`. It installs an owner through `backbone_core::actions::install::testing` (the `test-support` feature, enabled only for those tests). A refusal test must also assert that the database did not change, and show the same request succeeding when allowed.
- **Plugins**: the first plugin with a route or an action ships with a test that its route returns 404 or 403, and its action returns `PluginDisabled`, while it is switched off.
- **Config**: environment variables only, documented in `.env.example`. Secrets never in `setting` rows unless encrypted.
- **Logging**: structured `tracing` events; never log tokens, passwords, pay or personal fields.
- **Audit**: `core::audit` writes references only (actor, action, subject). Free text is personal data by default; `before`/`after` stay unused.
- **Exports**: every CSV cell goes through `core::csv`. A cell starting with `=`, `+`, `-`, `@`, tab or carriage return is prefixed with `'` unless it is a plain number or phone number, so a stored value cannot run as a spreadsheet formula. JSON exports are not escaped; they must round-trip exactly.
- **Comments**: explain why, not what. No commented-out code.
