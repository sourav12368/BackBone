# M4 Leads audit

Reviewed 8632509 (`milestone/M8`, which contains M4) on 2026-12-23 against the M4 definition in [BUILD.md](../BUILD.md). Synthetic records only. The Meta calls use a stand-in Graph client; nothing reached Meta.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| A Meta test lead reaches its owner's My Work within a minute | Pass | `crates/app/src/lead_follow_up_tests.rs:83` (reaches the owner and follows a reassignment). The signed delivery that files the lead read from Graph is `crates/app/src/meta_leads/tests.rs:162`. |
| Moving a lead without a next follow-up is refused with a plain message | Pass | `crates/plugins/leads/src/stage_move/tests.rs:118` (refused, nothing written) and `:137` (a past follow-up is refused). |
| A duplicate by email or phone is flagged | Pass | `crates/plugins/leads/src/duplicates.rs:70`; imported duplicates flagged at `import/tests.rs:124`. |
| Pipelines with named stages, round-robin assignment, CSV import with column mapping | Pass | `pipeline/tests.rs:49` and `:70`; `assign/tests.rs:125`; `import/tests.rs:181`. |
| Signature checks on intake | Pass | Web form: `crates/plugins/leads/src/intake/tests.rs:203`; core: `crates/core/src/actions/intake/tests.rs:30` (malformed signature refused before any database read); Meta: unsigned deliveries refused at `meta_leads/tests.rs:162`. |

## Privacy

Lead erasure and export exist (`crates/plugins/leads/src/erase.rs`). Marketing permission is separate from staff consent (decision 0024). Intake delivery records are purged by hand for a number of days, at least seven, never on a timer (#418, owner's decision of 23 Dec).

## Local follow-up since the audit

Connect Meta now masks the app secret (`leads/src/screens.rs`). A live provider check still needs a test account.

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| Medium | Open | The Meta flow is proven only against a stand-in Graph client. Before real use, run one test lead from a Meta test app and check the app secret and token handling. Needs the owner's Meta credentials. |
| Low | Open | `phone` marketing permission exists in the model but I found no code that sends by phone; keep it unused until a decision. |

## Verification and limits

No open critical or high findings. Gate on 8632509 passed: layout, fmt, locked build, Clippy with warnings denied, 876 tests with 0 failures, brand check and role-grants (leads and marketing consent sections). Browser pass: the M3 thread ran a real-browser pass on this head on 2026-12-23 (restricted app role, row-level security on, 390 px width, axe on 42 page views: 0 serious or critical, no permission errors in the app log, a real-Chromium form post to five plugin actions accepted). I did not rerun it; I rely on that thread's report. Email delivery could not be tested because it needs a real TLS mail relay.
