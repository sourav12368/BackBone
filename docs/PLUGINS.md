# Plugins

Backbone is a core plus plugins. The core is the "workstation": database, sign-in, people, roles, permissions, actions, events, audit, settings, brand and the app shell. Everything else is a plugin.

## What a plugin is (v1)

A Rust module under `crates/plugins/<name>`, compiled into the one binary, with a manifest:

```toml
# crates/plugins/leads/plugin.toml
id = "leads"
name = "Leads"                 # default label; clients can rename in voice.toml
version = "1.0.0"
requires = ["core>=1.0"]
optional = ["whatsapp", "automation"]

[[capabilities]]               # appear as columns in the permission grid
id = "leads.view"
[[capabilities]]
id = "leads.edit"
[[capabilities]]
id = "leads.assign"

[menu]
section = "Sales"
icon = "users"

[events]                       # what it publishes and listens to
publishes = ["lead.created", "lead.stage_changed", "followup.due", "followup.missed"]
listens = ["whatsapp.message_received"]

[settings]                     # shown in the super-admin console
round_robin = { type = "bool", default = true }
```

Each plugin is a crate at `crates/plugins/<id>` named `backbone-plugin-<id>` that depends on `backbone-core` and on no other plugin. It exports `ID` and `migrate(pool)`; the app lists the linked plugins in `crates/app/src/plugins.rs`, in dependency order, and `backbone migrate` runs core first, then each plugin. A plugin's migrations live in `migrations/<id>/` and are tracked in their own `_sqlx_migrations_<id>` table, so version numbers start at 0001 in every plugin.

The plugin provides: its migrations, its actions, its screens, its event handlers, its settings form and its seed data.

## Switching plugins on and off

The super-admin console lists every plugin with an on/off switch and its dependencies.

- **Off for the company**: menu items, screens, actions and workers stop. Data stays and returns when switched on.
- **Off for a role, group or person**: through the permission grid. Turning off `leads.view` for a role hides the plugin for that role.
- **Dependencies**: switching off a plugin that others need shows which ones will be affected, in plain words, before confirming.
- Every change is an audited action.

## Rules for plugin code

1. Own tables only, prefixed with the plugin id.
2. Talk to other plugins only through their public actions and events, never their tables.
3. Every action declares its capability and scope.
4. Every screen label comes from the glossary and `voice.toml`.
5. A plugin can be switched off without breaking the core or other plugins.

## Later: plugins from separate repos

For features built outside this repo, plugins will be loadable as sandboxed WebAssembly components (wasmtime). They get a narrow host API: call permitted actions, read permitted data, publish and subscribe to events, render through server components. This keeps third-party code from touching the database directly. Planned after v1.

## v1 plugin list

| Plugin | Depends on | Publishes |
| --- | --- | --- |
| `my_work` | core | `task.completed`, `task.overdue`, `task.reconciled` |
| `projects` | core, my_work | `project.created`, `task.created` |
| `leads` | core, my_work | `lead.created`, `lead.stage_changed`, `followup.due`, `followup.missed` |
| `people` | core | `employee.joined`, `employee.left`, `attendance.marked`, `leave.requested`, `leave.decided` |
| `payroll` | core, people | `payroll.drafted`, `payroll.locked` |
| `whatsapp` | core | `whatsapp.message_received`, `whatsapp.message_status` |
| `finance` | core | `invoice.issued`, `payment.received`, `invoice.overdue` |
| `automation` | core | `rule.run_finished` |
| `reports` | core | `digest.sent` |

## Screens

A plugin gives the web layer a screen function, `screens::screen(ctx, path)`, and the app registers it at start-up (decision 0039). The function returns a `core::screens::Screen` built from a few blocks (heading, data heading, text, link to another page of the plugin, table) with label keys from the glossary, never markup. It reads through the plugin's own authorised queries, so scope and company are decided there. `/app/{id}` is the home screen (empty path) and `/app/{id}/{page}` a sub-page; an unknown page is a plain not-found. The web layer escapes every data cell. 
A `Board` block shows columns of cards. Each card has plain buttons that post a form to `POST /app/{id}/do/{action}`, so a board works without script. The plugin registers one function with `core::screens::register_actions`; the web layer checks the origin, the session and the plugin switch, then hands the form fields (without `back`, which only picks the page to return to) to that function, which runs the plugin's own action and returns the new column. A script asking for JSON gets `{"column": ...}`; a plain form is redirected to `/app/{id}/{back}`, where `back` is limited to letters, digits, `-`, `_` and `/`. A page with a board adds `script-src 'self'; connect-src 'self'` to its policy and loads `/assets/board.js`, which adds drag and drop and updates the page when the server accepts the move; a refusal leaves the card where it was. Other forms come later.
