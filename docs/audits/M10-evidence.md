# M10 hardening evidence (23 December 2026)

Measured on `milestone/M8` plus PR 408, from a cloud container with 4 shared cores, with the
restricted `app` database role. Nothing here replaces the independent assessment (#214), which
needs the owner.

## Offline reconciliation against BUILD.md (#215)

The original measurements below predate the follow-up. The local comparison starts
at `662897b` and includes #431, #432 with core migration 0030 and the payroll
export from `53101b0`. No live service or release was tested.

| Milestone | Verdict and remaining evidence |
| --- | --- |
| M0 | Local workspace builds. Hosted CI remains unverified. |
| M1 | Built. Owner sign-off withheld. Keep #90 open for the export design. |
| M2 | Invitation delivery through a test transport, activation and first login covered locally. Live SMTP delivery still needs verification. |
| M3 | Built. Picker and duty grant changes covered locally. |
| M4 | Built with stand-in Graph coverage. Live lead delivery unverified. |
| M5 | Built. Payroll removal tested locally. Periods await owner approval. |
| M6 | Built. Manual finance removal tested locally. Keep #373 and the batch event decision open. |
| M7 | Built. Digest uses the outgoing queue. Confirm STOP languages, templates, Meta and relay delivery. |
| M8 | Built. Assignee preservation covered locally. Await review of the combined changes. |
| M9 | Unproven. Run installer, release, upgrade, recovery, scanner, proxy and monitoring drills on an isolated host. |
| M10 | Partial. Recheck browser performance after favicon and CSS cache changes. The earlier 496 ms p95 misses the 300 ms target. Repeat with 200 clients on a representative server and complete independent assessment. |

### Proxy boundary (#83 and #84)

The HTTP test `sign_in_and_reset_use_the_socket_peer_until_proxy_trust_is_configured`
varies the forwarded header and socket peer independently. Only the socket peer
separates the buckets. A shared proxy can therefore throttle unrelated users.
Process counters are lost on restart. The database account lockout in 0047 survives.
Keep both issues open until a trusted forwarding boundary is specified and tested
through Caddy. Do not trust an arbitrary client header.

### Integration review after 42f3d47

The invitation flow uses migration 0031. See `crates/core/src/actions/invitation.rs`
for expiry, concurrent acceptance, rollback, cancellation and replay tests.
`crates/web/src/http_tests.rs` exercises an invited employee using the restricted
database role. The mail worker uses a synthetic transport in tests. No live inbox
or browser was exercised.

The three security findings from `6317dd6` were reproduced locally against
`1f97521` and resolved in `071d68b`. The four database regression tests failed
before the fix. A separate probe of both original download write sequences
returned success and wrote nine synthetic bytes after unlink failed. The seven
new regression tests in `b32dba3` and `cb43a7d` passed together after integration.

| Severity | Finding and disposition | Verification |
| --- | --- | --- |
| High | Fixed. `crates/plugins/finance/src/queries.rs:543–607` checks the customer and every document owner in the same statement. If any are outside scope the entire export returns NotFound, including invoice recipients. | `crates/plugins/finance/src/actions/erase/tests.rs:301–401` checks Own, Team, archived teams, All and 10,000 versus 10,001 rows. |
| Medium | Fixed. `crates/core/src/screens.rs:256–283` refuses to write if unlink fails or another link remains on Unix. Finance and payroll call it at `crates/plugins/finance/src/screens.rs:1146` and `crates/plugins/payroll/src/screens.rs:1010`. | `crates/plugins/finance/src/screens/tests.rs:509` and `crates/plugins/payroll/src/screens/tests.rs:1098` check zero bytes on refusal, successful unlink and readable content after rewind. |
| Medium | Fixed. `crates/plugins/automation/src/queries.rs:148,205–206,238–240` and `crates/plugins/automation/src/actions/rules.rs:280–282` require matching companies and consistent run and rule references. | `crates/plugins/automation/src/actions/tests.rs:898–925` checks history, open counts, valid controls and refused dismissal with no changes to records, audit or events. |
| Low | Fixed. `app_css` in `crates/web/src/lib.rs` reads CSS from disk on every request in debug builds. Release builds still cache it. | Not covered by a test. |

A second pass after `32babf8` found and fixed the following. The deployment changes
were not run: no Docker host or Caddy build was available.

| Severity | Finding and disposition | Verification |
| --- | --- | --- |
| High | Fixed. A queued digest was still sent after its reader lost `reports.view`, their scope narrowed or the schedule stopped. `still_allowed` in `crates/plugins/reports/src/actions.rs` recounts under the current scope at handoff. An email already handed to the outgoing queue is not rechecked. | `stale_digest_is_refused_after_scope_narrows_or_schedule_stops` and `revoked_reports_view_blocks_queued_whatsapp_before_dispatch` failed before the fix. |
| Medium | Fixed. Login outcomes raced with lockout and erasure. `crates/core/src/actions/sessions.rs` now takes the person row lock before recording a failure or creating a session. | Regression tests added in `2e2cc45`. |
| Medium | Fixed. Queued WhatsApp messages skipped the 24-hour window and template approval at send time, and joins did not compare companies. The inbox showed the oldest 500 messages instead of the newest. | `queued_replies_and_templates_need_current_window_or_approval` and `inbox_shows_latest_local_messages_and_refuses_mismatched_contacts`. |
| Medium | Fixed. Invoice mail took a second pool connection while holding its claim, which could exhaust the pool. The row lock is still held while the relay accepts the message. | `invoice_mail_uses_the_claim_connection_for_company_lookup`. |
| Low | Fixed. The My Work team screen read names without rechecking which staff the reader manages. | `team_screen_names_recheck_managed_staff_before_reading`. |
| Medium | Changed, unverified. The proxy replaced the app's own content policy, and its limits missed the invitation, breach and DPIA paths. Production did not pass mail settings to the app, and the installer did not start the scanner. | Run `scripts/check-proxy.py` and `scripts/check-vps.sh` on a disposable host. |

Antigravity reported a single local release run per load level from 42f3d47 to
b3fd496. At 200 clients the p95 changed from 124 to 107 ms. At 50 clients it
changed from 37 to 49 ms. These runs used one synthetic session on a Mac.
`scripts/load-test.cjs:15–33` follows redirects, checks the final HTTP status and
does not enforce the latency threshold. Repeat on representative infrastructure
with a separate generator, authenticated page assertions and repeated samples.
The earlier production target remains unproven.

### Candidate issue reconciliation

Check current titles and acceptance evidence before closing anything. Candidates from
the saved inventory are M3 #136, #142–143, #145–146, #259, #329, #335–336,
#360–361, M4 #147–158, #160–163 and #370–372, M5 #164–177, M6 #178–186,
M7 #187–197, M8 #198–205 and M10 #208–213. Check #160–163 individually.
Review #118 and draft #384 for supersession. Leave #278 for the owner.

Keep #43, #80–88, #90, #206–207, #214–215 and #373 open. For #287 the
lease fixtures now expire selected rows explicitly. For #306 the step-up fixtures
avoid the end of the authenticator interval. For #332 test PDF font subsets and
standalone action keys separately. Validate issue closure against the live tracker later.

### Proposed follow-up for review against main

**Add staff onboarding, manual retention controls and queued digest delivery**

Review the local changes since `662897b` against the current base before publication.
Check the two core migration numbers, app-role grants, refusal paths, confirmation
counts and audit entries. Include the local test results with the review. Decision
0049 is proposed. No periods are activated by this change. Confirm owner policy,
branding and sign-off separately. No deployment or release approval is implied.

## 1. SECURITY.md controls and what checks them (#208)

Status: **Tested** (an executable check runs in the local gate), **CI only** (needs Docker or a
VM, runs in GitHub Actions workflows that the billing block currently stops), **Gap** (the
control as written is not met; it needs a decision, listed in section 5).

| Control | Check | Status |
| --- | --- | --- |
| Transport: strict CSP, secure headers | `every_response_carries_the_baseline_headers` (web), `scripts/check-proxy.py` | Tested; HSTS and TLS: CI only |
| Sign-in: Argon2id | `core/src/actions/sessions.rs` hashes with `Argon2::default()` (Argon2id in the `argon2` crate); the sign-in and reset tests exercise it | Tested |
| Sign-in: rate limit | `Attempts` unit tests in `web/src/sessions.rs` (8 per account and 60 per address a minute), ADR 0017 | Tested |
| Sign-in: lockout | `ten_failed_sign_ins_lock_the_account_until_the_lock_expires` (core), `verify_sign_in_lock_grants` in `scripts/check-role-grants.sh`; decision 0047 (accepted) | Tested |
| Sign-in: TOTP | Every sign-in joins `totp`; password reset needs a code | Tested (stricter than written: everyone, not only owner, admins and pay viewers) |
| Sessions: HTTP-only, SameSite=Strict, expiry, revocable, ended on deactivation | `http_tests` (`sign_in` asserts the session cookie is `__Host-`, Secure, HttpOnly, SameSite=Strict with no Domain; expired and revoked sessions, `the_signed_in_frame_needs_a_live_session`), `deactivation_revokes_every_session_and_audits_once` | Tested |
| CSRF origin checks | `every_state_changing_route_refuses_a_missing_foreign_null_or_duplicate_origin` (core and plugin form and upload routes) | Tested |
| Authorization: capability and scope | `a_signed_in_person_without_the_capability_is_refused_on_every_protected_route`, per-plugin refusal tests, `scripts/check-role-grants.sh` (least-privilege grants, fresh and upgrade) | Tested |
| Authorization: **PostgreSQL RLS on pay and personal tables** | Row-level security is enabled on the six pay tables and the eight people tables, with one `company_rows` policy each keyed on the transaction setting `app.company`, which `authorize_read` and `dispatch` bind. Tests as the restricted app role show other companies and unbound sessions see no rows (decision 0048, accepted) | Met, pending owner acceptance of 0048 |
| Data at rest: field encryption | `a_sealed_value_opens_only_for_its_purpose_and_id` (core `fields`), salary and bank tests in payroll (`salary_and_bank_details_are_entered_masked_and_never_shown_back`) | Tested |
| Secrets (Meta, WhatsApp) | Meta app secret and web-form secrets are sealed (`intake` tests); WhatsApp is in M7 and not yet merged | Tested for what is merged |
| Webhooks: signature before storing | `a_signed_post_files_a_lead_and_everything_else_is_refused`, flood and endpoint-limit tests in `app/src/intake/tests.rs`; Meta tests in `app/src/meta_leads` | Tested |
| One-time links | `a_link_is_issued_stored_only_as_a_hash_and_used_once`, `two_people_racing_with_one_link_decide_exactly_once`, expired and foreign link tests (people) | Tested |
| Password reset | `reset_is_single_use_and_revokes_sessions`, `a_reset_request_looks_the_same_for_known_and_unknown_addresses`, `reset_requests_are_throttled_per_address_without_changing_the_response`, reset cleanup tests | Tested |
| Logs: redacted | New `logs_carry_only_fixed_labels` (app): the only output calls are fixed labels and the one-time install lines; adding any other print, `dbg!` or logging crate fails the test. `scripts/check-proxy.py` also checks a log canary at the proxy | Tested |
| Event history append-only | `app_role_cannot_rewrite_event_history`, role-grants script | Tested |
| Dependencies | `cargo deny check` (advisories, bans, licenses, sources) passes in the local gate; see section 2 | Tested; `cargo audit` itself not run (section 2) |
| Exports: CSV formula escaping | `formula_prefixes_are_neutralised` (`core::csv`), payroll CSV test | Tested |
| Server: SSH keys, firewall, updates, non-root containers | `scripts/check-vps.sh` drill on a disposable VM, `installer.yml` | CI only; a real VM is the owner's |
| Backups: encrypted, offsite, restore-tested weekly | `scripts/check-backup.sh`, `deploy/backup.sh` | CI only; offsite target is the owner's |

## 2. Dependencies (#212)

`cargo deny 0.22.3 check` on `milestone/M8`: advisories ok, bans ok, licenses ok, sources ok
(the advisory database is RustSec's, the same one `cargo audit` reads). No advisory is ignored
by `deny.toml` beyond what it already records. SECURITY.md also names `cargo audit`; it adds
nothing over `cargo deny check advisories`, so either the sentence should say so or CI should
run both. This is a wording decision, not a finding.

## 3. Accessibility and Lighthouse (#213)

`scripts/check-axe.cjs` (axe-core 4.14.1, tags wcag2a, wcag2aa, wcag21a, wcag21aa,
best-practice) over 16 screens (sign-in, menu, My Work, projects and tasks, leads, people and
leave, payroll, invoices, a customer form, automation and its history, admin people and roles)
at 390, 768 and 1280 px, as the owner: **48 page views, 0 violations** (33 rules passed on a
sample page, none incomplete).

Lighthouse 13.9.1 (headless Chromium, mobile profile, localhost, so no HTTPS) on `/menu`,
`/app/my_work` and `/app/leads`: performance 100, accessibility 100, best practices 96. The 4
points are: `/favicon.ico` answers 404 (a console error), and `/assets/app.css` (83 KB) is sent
without a cache lifetime. Both are small follow-ups, not security findings.

## 4. Load test (#208 acceptance: p95 under 300 ms)

`scripts/load-test.cjs`, release build, same 4-core machine running the load generator, eight
read pages, owner session, no think time:

| Clients | Requests | req/s | p50 | p95 | p99 |
| --- | --- | --- | --- | --- | --- |
| 1 | 16 | n/a | 14 ms | 56 ms | 56 ms |
| 20 | 100 | n/a | 39 ms | 81 ms | 99 ms |
| 50 | 1,000 | n/a | 46 to 132 ms by page | 74 to 148 ms by page (slowest: My Work) | n/a |
| 200 | 4,000 | 634 | 288 ms | **496 ms** | 589 ms |

All responses were 200. At 200 clients that never pause, the server is CPU-bound at about 630
requests a second, so every client waits for the others; that is a worst case and it misses the
300 ms target. Real staff pause between pages, so the useful number is the 20 to 50 client rows
(p95 under 150 ms on every page). Whether 200 concurrent staff meet 300 ms must be measured on
the real server with a generator on a different machine, which is the owner's VM. A debug build
gave p95 653 ms at 200 clients, so the release build is what to deploy.

## 5. What needs a decision or the owner

- **RLS** (section 1): built as decision 0048 on the pay and people tables, accepted by the owner
  on 2026-12-23. Nothing left to decide.
- **Lockout** (section 1): built as decision 0047, accepted by the owner on 2026-12-23: ten
  failures in 15 minutes lock a known account for 15 minutes, kept in the database.
- Real HTTPS, HSTS, firewall and backup checks run only on a VM or in the Actions workflows.
- Independent assessment (#214), the server, production secrets and the offsite backup target
  are the owner's.

`scripts/check-browser-post.cjs` posts an empty form from a real browser and fails on a 403 or on an `Origin` other than the page's own. It would have caught the `Referrer-Policy: no-referrer` regression fixed in PR 414.
