# Decision records

One file per decision that changes direction. Never edit an accepted record to change its meaning: write a new one that supersedes it and update the old one's status line.

To add one: copy [0000-template.md](0000-template.md) to the next number, `NNNN-short-slug.md`, and add a row below in the same PR. Only the owner can mark a record Accepted.

| # | Decision | Status |
| --- | --- | --- |
| [0001](0001-build-from-scratch.md) | Build from scratch, nothing from Ever Gauzy | Accepted |
| [0002](0002-fixed-modules-not-no-code.md) | Fixed modules, not a no-code builder | Accepted |
| [0003](0003-rust-axum-leptos-postgres.md) | Rust with Axum, Leptos and PostgreSQL | Accepted |
| [0004](0004-agent-workflow.md) | Claude orchestrates, Antigravity writes, Codex audits | Accepted (see 0030 for role assignments) |
| [0005](0005-closed-source-white-label.md) | Closed source, white-label product | Accepted |
| [0006](0006-core-plus-plugins.md) | Core plus plugins, switched per company, role, person | Accepted |
| [0007](0007-one-install-per-client.md) | One private install per client | Accepted |
| [0008](0008-whatsapp-and-invoicing.md) | WhatsApp (official API) and invoicing plugins | Accepted |
| [0009](0009-tailwind-daisyui-themes.md) | Tailwind and daisyUI 5, one theme per brand | Accepted |
| [0010](0010-agent-builds-first-release.md) | One coding agent builds v1 end to end, audit afterwards | Accepted (see 0030 for single-writer rule) |
| [0011](0011-uk-eu-market.md) | Sell to UK and EU companies | Accepted |
| [0012](0012-advisor-log.md) | Record architecture consultations | Accepted |
| [0013](0013-health-probes.md) | Separate liveness and database readiness | Accepted |
| [0014](0014-install-access.md) | Serialise access changes during actions | Accepted |
| [0015](0015-owner-enrolment.md) | Verify the first owner's authenticator during setup | Accepted |
| [0016](0016-session-locks.md) | Recheck credentials before starting a session | Accepted |
| [0017](0017-login-limits.md) | Limit sign-in attempts in memory | Accepted |
| [0018](0018-scope-precedence.md) | Resolve role, group and personal grants | Accepted |
| [0019](0019-plugin-state.md) | Enforce live plugin switches | Accepted |
| [0020](0020-runtime-brand-kit.md) | Validate brand kits at startup | Accepted |
| [0021](0021-regional-settings.md) | Keep regional preferences on the company | Accepted |
| [0022](0022-password-reset.md) | Deliver single-use password codes through the worker | Accepted |
| [0023](0023-reset-export-retention.md) | Limit reset exports and separate retention policy from enforcement | Accepted |
| [0024](0024-marketing-permissions.md) | Marketing permission and suppression for leads, separate from staff consent | Accepted |
| [0025](0025-erasure-safeguards.md) | Confirm, justify, hold-check and never rewrite history on erasure | Accepted |
| [0026](0026-retention-typed-and-justified.md) | Type retention data types, rename the switch and keep justified history | Accepted |
| [0027](0027-audit-references-only.md) | Audit log stores references, never personal values | Accepted |
| [0028](0028-intro-video-in-repo.md) | Keep the intro video in docs/assets | Accepted |
| [0029](0029-admin-brand-settings.md) | Admin brand settings contract | Accepted |
| [0030](0030-milestone-workflow.md) | Milestone branches, agent review roles and temporary local gate | Accepted |
| [0031](0031-event-payloads.md) | Versioned task event references | Accepted |
| [0032](0032-event-consumer.md) | Durable delivery to each event consumer | Accepted |
| [0033](0033-scheduler-authority.md) | Narrow authority for recurring duties | Accepted |
| [0034](0034-private-file-storage.md) | Private attachment storage on the files volume | Accepted |
| [0035](0035-register-pdf.md) | Render the breach register with Krilla | Accepted |
| [0036](0036-duty-destination-and-delegation.md) | Duty destination, delegation and occurrence record | Accepted |
| [0037](0037-scheduled-authority.md) | How the scheduled authority is built | Accepted |
| [0038](0038-attachment-quarantine.md) | Attachment metadata, quota and scan gate | Accepted |
| [0039](0039-plugin-screens.md) | Plugin screens as a declared model | Accepted |
| [0040](0040-claude-audits-and-integrates.md) | Claude audits and integrates issue PRs | Accepted |
| [0041](0041-cross-plugin-calls.md) | Cross-plugin calls through a core registry | Accepted |
| [0042](0042-rules-run-as-their-creator.md) | Automation rules run as their creator | Accepted |
| [0045](0045-approval-link-delivery.md) | Deliver approval links through one shared outgoing email queue | Accepted |
| [0043](0043-signed-intake-sources.md) | Signed intake sources | Accepted |
| [0049](0049-finance-and-payroll-retention.md) | Finance and payroll retention | Proposed |
| [0048](0048-row-level-security-on-pay-and-personal-tables.md) | Row-level security on pay and personal tables | Accepted |
| [0047](0047-persistent-sign-in-lockout.md) | Lock an account after repeated failed sign-ins, in the database | Accepted |
| [0046](0046-whatsapp-and-reports.md) | WhatsApp inbox, opt-in sending and owner digests | Accepted |

The working name, Backbone, was chosen by the owner on 2026-12-14. Whether it is kept for the UK and EU market is open (trademark conflict found); the code keeps the vendor name configurable.
