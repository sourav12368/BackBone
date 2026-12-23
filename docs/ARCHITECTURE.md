# Architecture

> Accepted: Rust with Axum, Leptos and PostgreSQL ([decision 0003](decisions/0003-rust-axum-leptos-postgres.md)). Everything else on this page is a design-phase proposal until a decision record accepts it.

## Shape

One Rust program and one PostgreSQL database per client install, behind Caddy, packaged with Docker Compose. Only the proxy faces the internet.

```
Browser / phone (PWA) ──HTTPS──▶ Caddy ──▶ backbone (Rust)
Meta Lead Ads webhook ─────────▶           ├─ web: Axum routes + Leptos screens
WhatsApp Cloud API webhook ────▶           ├─ core: auth, people, roles, permissions, actions, events, audit
                                           ├─ plugins: my_work, projects, leads, people, payroll,
                                           │           whatsapp, finance, automation, reports
                                           └─ worker: events, schedules, outbound email/WhatsApp (email through one shared queue, decision 0045)
                                                │
                                   PostgreSQL ◀─┘   files volume   SMTP   WhatsApp Cloud API
                                        │
                              nightly encrypted offsite backup + weekly restore test
```

## Stack

| Layer | Choice | Why |
| --- | --- | --- |
| HTTP | Axum on Tokio | Mature, fast, widely used |
| Screens | Leptos, server-rendered, interactivity only where needed | Fast first paint on cheap phones, all Rust |
| Styling | Tailwind CSS + daisyUI 5 | Plain CSS components; themes are CSS variables, which makes white-label a theme swap |
| Data | PostgreSQL + SQLx | Checked queries, transactions, full-text search, row-level security |
| Jobs | `events` table + in-process workers (`SELECT ... FOR UPDATE SKIP LOCKED`) | No Redis or queue server |
| Auth | Argon2id, server-side sessions in secure HTTP-only cookies, TOTP for admins/HR, passkeys later | No tokens in browser storage |
| PDFs | Typst | Payslips, invoices, reports |
| Proxy | Caddy (or the host's existing proxy) | Automatic HTTPS |
| Packaging | Docker Compose: app, db, proxy | One command install, update, rollback |

Considered and not chosen now: Laravel for Rust (public beta 1 Dec 2026, revisit at design gate), Topcoat (early), egui (canvas UI, weak on phones and accessibility).

## Core concepts

- **Action**: the only way to change data. `Action { input, authorize(ctx), execute(tx) -> Output }`. Each run writes its change, one or more events and one audit entry in a single transaction.
- **Event**: an append-only row `(id, kind, subject, payload, created_at, processed_at)`. Workers process events to run automation rules, send notifications and call webhooks. Failures retry with backoff and land in a visible dead-letter list.
- **Permission**: `(role, plugin, capability, scope)` where scope is Own, Team or All. Checked in `authorize` for actions and in the query builder for reads. PostgreSQL row-level security is a second line of defence for the most sensitive tables (pay, personal data).
- **Plugin**: see [PLUGINS.md](PLUGINS.md).
- **Brand kit**: `brand/brand.toml`, `tokens.toml`, `voice.toml`, logos. Built into a daisyUI theme and the label dictionary. `backbone brand check` validates contrast (WCAG AA), logo sizes and label lengths.

## Data

- Every table has `id` (UUIDv7), `created_at`, `updated_at`, `created_by`.
- Sensitive fields (salary, bank, ID numbers, phone) are encrypted at field level with a key outside the database.
- Soft delete for people and leads (deactivate, anonymise on request); hard delete only through an audited admin action.
- Each plugin owns its tables, prefixed by plugin name (`leads_`, `payroll_`).

## Performance targets

Under 300 ms server time per page, under 1 s to usable on a 4G phone, under 200 KB first load, Core Web Vitals green, app memory under 300 MB.
