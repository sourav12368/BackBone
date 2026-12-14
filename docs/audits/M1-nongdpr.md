# M1 audit: sign-in, access, brand, language and plugin switches

Scope: the non-GDPR parts of M1 in [BUILD.md](../BUILD.md), checked against the M1 definition of done, [AGENTS.md](../../AGENTS.md) and [CODING.md](../CODING.md). Read from `main` at `72757b2` (after the GDPR continuation PRs #55, #56, #44, #58, #60, #62, #73, #74, #75, #77 and #76 merged); the first draft was against `9a91933`. Line references are to that commit. The GDPR work has its own reviews and is out of scope here. This is a documentation-only audit: no application code is changed by it, and production go-live requirements are tracked separately and are not part of M1 sign-off. Findings that belong to M2 are marked so they are not counted twice.

Method: read the code and tests and ran nothing new; nothing was executed to produce this audit beyond the checks each merged PR already ran in CI. Severity: Critical (breach or data loss now), High (will fail the definition of done or a security control), Medium (real weakness with a workaround), Low (polish or hardening).

## M1 definition of done

| Check | Verdict | Evidence |
| --- | --- | --- |
| A test signs in | Met | `sign_in_replay_and_sign_out`, `crates/core/src/actions/install.rs:637` |
| A person without a capability gets 403 from the screen and the action | Mostly met | Action refusal is tested (`missing_or_insufficient_access_leaves_no_trace`, `tests.rs:1473`). The live CI fixture removes superadmin from the signed-in person, then asserts `GET` and `POST /settings/region` both return 403, with settings, event and audit counts unchanged (`scripts/check-install.py:217-221`; run by the Compose job, `ci.yml:78-81`). Still unproven: a non-superadmin posting to `/api/plugins`, and a role and permission matrix. See F-06 |
| Every action writes exactly one audit entry | Met by construction, partly tested | One runner (`dispatch`) writes the entry through `audit.rs:50,68`; the entry now holds references only (ADR 0027). Per-action tests assert counts. No test fails when a new action skips it. See F-07 |
| Switching a plugin off removes its routes and menu | Met for the surface that exists | The live fixture switches a plugin on, sees `/api/plugins/leads` return 200, switches it off and sees 404, and the menu drops it (`check-install.py:187-196`); the action path is covered by `owner_switches_are_atomic_and_keep_plugin_state` (`tests.rs:1748`). No plugin has functional routes or action gates of its own yet, so the rule still has to be applied from M3. See F-09 |
| An export zip contains all their rows | Met for the tables listed | Merged: #24, #44, #75, #77. `EXPORT_LEDGER` (#76) now fails when a table that references a person is not listed. Reviewed separately; not re-audited here |
| A password can be reset safely | Met, with gaps in evidence | Added in this revision. See section 6 and F-17 to F-19 |

## 1. Sign-in and TOTP: partly met

Met: Argon2id with default parameters (about 19 MiB, 2 passes, OWASP minimum) in a blocking task with a concurrency cap (`sessions.rs:28-62`); an unknown email still runs a hash so timing does not reveal accounts (`sessions.rs:50`); random 32-byte tokens, only the SHA-256 digest is stored (`sessions.rs:22-26,64-72`); sessions expire after 8 hours; TOTP seeds are encrypted with XChaCha20-Poly1305 bound to the person (`sessions.rs:185-203`); one use per 30-second step (`sessions.rs:213-223`); `__Host-` cookie with Secure, HttpOnly, SameSite=Strict (`web/src/sessions.rs:26,149-154`); origin check on state-changing posts (`web/src/sessions.rs:140`); passwords of 15 to 256 characters; no default passwords, owner enrolled interactively (`cli/src/lib.rs:26-48`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-01 | Medium | Anyone can lock a person out. The per-account limit is eight attempts a minute counted on attempts, not failures, so eight bad posts for a colleague's email stop their sign-in for a minute, repeatably | `web/src/sessions.rs:44-72` | Count only failures for the account limit and key the account window by account and peer together, or add a short backoff instead of refusal. Review in M10 per decision 0017 |
| F-02 | Medium | The per-peer limit uses the socket address. Behind Caddy every user shares the proxy's address, so 60 sign-ins a minute applies to the whole company and per-address limits protect nothing. The windows are in memory, so a restart or a second replica resets them (decision 0017). Password reset uses its own windows of the same kind (`requests`, `confirmations`) | `web/src/sessions.rs:34-37,66` | Add a trusted-proxy setting and read the forwarded address only from it, with per-account and per-peer controls, bounded memory and a test through a real proxy. Do not key the account limit only by account plus address, which would weaken distributed lockout protection. Required before any deployment behind a proxy |
| F-03 | Medium | Sign-in needs a TOTP row for everyone (`JOIN totp`), but M1 asks for TOTP for owner and admins only. A person without one can never sign in. There is no enrolment path for anyone but the owner | `sessions.rs:41` | Decide in M2 invite design: require TOTP for everyone and build enrolment, or make it role-based. Record it in a decision |
| F-04 | Medium | Four concurrent sign-ins hold all hash slots and later attempts are refused as "denied", so a handful of slow requests block sign-in for everyone | `sessions.rs:13,38` | Queue briefly instead of failing, and keep the per-peer limit upstream of the slot |
| F-05 | Low | Fixed 8-hour sessions: no idle timeout, no list of sessions, sign-out ends only the current one. TOTP accepts only the current 30-second window, so a slow clock fails | `sessions.rs:123,206` | Add an idle limit and allow one step of drift, with the replay guard kept. M10 hardening |

Session handling checked in the second pass: the new token is 32 random bytes from the OS generator, drawn inside the sign-in action and never derived from the incoming cookie (`core/src/actions/sessions.rs:64-68`), so a pre-login cookie is not adopted; duplicate session cookies and duplicate origins are refused (`web/src/sessions.rs:273-279`, test `duplicate_origins_and_cookies_are_denied`, line 327). Not yet proven by a test: a router test that supplies a pre-login cookie, signs in and asserts the issued cookie differs and the supplied value cannot authenticate, and races between sign-in and a credential change, expiry or revocation (F-20).

Origin checks are present on every existing state-changing POST (`web/src/sessions.rs:227,253,293`; `screens.rs:332,403,442,502,521`), and the live fixture asserts them for sign-in, the settings screen and sign-out. It does not cover every route, and it does not test a missing, `null` or duplicate origin on each. Audited `GET` exports have no CSRF treatment; that is a design question to settle separately and no cross-origin data theft is claimed (F-21).

Other Low notes: no password-strength or breached-password check beyond length; hashes are never upgraded when parameters change; no global security headers beyond `nosniff`, no-store and a CSP on rendered pages (M10 covers headers, CSRF and lockout).

## 2. Roles, groups, capabilities, scopes and teams: partly met (data and resolution met, management is M2)

Met: tables and the capability view (`migrations/core/0004_scoped_access.sql:60-95`); precedence in `access` (`mod.rs:139-180`) is: a disabled plugin is refused for everyone, then superadmin gets All, then for everyone else an explicit refusal (`off`, including a refusal of the plugin's `.view`), then the widest grant, and no grant means refused. So the owner overrides an explicit refusal, as decision 0018 and `explicit_denials_and_company_switch_have_priority` (`tests.rs:1684`) say; the first draft reversed that order. Decision 0018 is still "Proposed"; a scope request can never widen (`actions_cannot_widen_own_scope`); team scope includes the manager and ignores archived teams, tested (`tests.rs:1295`); a shared advisory lock serialises access changes (`mod.rs:122-137`). There is no HTTP route that creates or edits roles, groups, teams or grants (`web/src/sessions.rs:100-126`); that is the absence of a feature, not proof that role changes will be safe once M2 adds them. Switching a plugin needs the `superadmin` capability (`plugins.rs:28`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-06 | Medium | The 403 path is tested for `/settings/region` (live, in CI) but not for the plugin toggle or across roles. The first draft of this audit wrongly said no HTTP route was tested; the screen test exists at `check-install.py:217-221`. The origin rejection at `screens.rs:332` is a different control (CSRF) and does not count as capability denial; capability denial is `settings_response` (`screens.rs:284`) | `check-install.py:208-221`, `ci.yml:78-81` | Add a negative `POST /api/plugins` with a valid non-superadmin session and a valid origin that changes nothing (state, event and audit counts), plus role and permission matrix cases for every route that needs a capability |
| F-07 | Medium | Two things changed since the first draft. Each action now declares its `AUTHORITY` instead of the runner matching names (#56, `mod.rs:105,263`), tested by `dispatch_rejects_an_authority_the_action_does_not_declare` (`tests.rs:2139`), and audit rows hold references only (#58). Still open: nothing stops a new action from skipping `dispatch` or its audit entry | `mod.rs:105,263`, `audit.rs:50,68` | Add a test over every registered action that exactly one audit row is written, or make `dispatch` the only caller that can reach `audit.rs` |
| F-08 | M2 | No action creates or edits roles, groups, teams or grants, and there is no `core.role_save`; they exist only through SQL. CODING.md names these actions. When M2 adds them it must test: a non-admin promoting themselves, widening a grant beyond the caller's own, forged target ids, and revocation taking effect on a live session | `docs/FUNCTIONS.md` vs `crates/core/src/actions/` | Tracked by M2 (admin console). Do not count it against M1 |

## 3. Brand check: met

Met: `backbone brand check` loads the kit and fails on bad colours, fonts, labels or logos (`cli/src/lib.rs:47-55`, run in CI Compose job); contrast checks cover body text at 4.5:1, controls on every base at 3:1 and control text at 4.5:1 with correct sRGB maths (`brand.rs:53-123`); labels are limited to 40 graphemes and reject control characters (`brand.rs:43-51`); values are validated before reaching CSS (`rejects_css_injection_and_invisible_controls`); logo size and metadata are bounded; vendor name comes from `brand/vendor.toml` and the screen text uses `{ $vendor }`.

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-10 | Low | A failure reports only `brand-contrast`, not which token pair failed, so a client cannot fix a kit | `brand.rs:105-110` | Name the pair in the message |
| F-11 | Low | The theme is light only (`color-scheme:light`); dark and light are M2 | `brand.rs:75` | M2 |

## 4. Language and regional settings: partly met

Met: en-GB dictionary with every key used by the screens present; locale, time zone, currency and week start are stored per company and validated (`settings.rs:42-60`), saved by an All-scope action with one audit entry (`regional_settings_require_full_access_and_audit_once`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-12 | Medium | A missing label renders as an empty string instead of failing: `unwrap_or_default` hides it, so a deleted key ships blank text. Regional formatting is also only tested for persistence, not for display with non-default settings | `screens.rs:64` | Add a complete inventory of the keys each page renders, and fail the test when one is missing. Add a test that renders dates, numbers and currency with a non-default locale, time zone and currency |
| F-13 | Low | Action errors have no dictionary entries (`action.denied` and the rest), so each screen maps statuses by hand, and every error page is titled "Settings unavailable" | `screens.rs:44,111-114`, `mod.rs:21-40` | Add `action.*` labels and one error page that picks its title from the key |
| F-14 | Low | `<html lang="en-GB">` and the zone list are fixed rather than read from company settings | `screens.rs:118`, `settings.rs:4` | Read them from the saved company settings when a second locale is added |

## 5. Plugin registry and switches: partly met

Met: nine manifests are compiled in and validated at start-up with a consistency test (`plugin.rs:49-152`); enabling checks prerequisites and disabling checks dependants, both refused with the blocking list (`plugins.rs:33-67`); only a superadmin can switch, with one audit entry and an event; a disabled plugin denies reads and actions and drops out of the menu (`plugins.rs:95-130`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-09 | Low | The existing surface is tested over real HTTP: metadata 200 then 404 after switching off, and the menu drops the entry (`check-install.py:187-196`). What is not yet testable is a plugin's own functional routes and action gates, because no plugin has any (manifests only, `crates/plugins/*/plugin.toml`). That belongs to M3, not M1 | `check-install.py:187-196` | Keep a standing rule: the first plugin with a route or action ships with a test that it returns 404 or 403 while switched off and that its actions return `PluginDisabled` |
| F-15 | Low | Manifests are compiled in with `include_str!`, so "loaded at start-up" means "built in"; adding a plugin needs a rebuild, which suits one install per client | `plugin.rs:49-60` | Say so in PLUGINS.md |
| F-16 | Low | Every action takes a shared advisory lock and access-changing actions take the exclusive one, so a slow erase or toggle stalls all actions for its duration | `mod.rs:85-99` | Keep access-changing actions short; revisit at the M10 load test |

## 6. Password reset: partly met (added in this revision)

Required by [BUILD.md](../BUILD.md), [SECURITY.md](../SECURITY.md) and decision 0022. Reviewed in `crates/core/src/actions/reset.rs`.

Met: a request deletes earlier codes for that person and stores a 128-bit code as a digest with an encrypted delivery payload, expiring in 15 minutes (`reset.rs:85-110`); completion decodes the code, checks expiry, active status, a constant-time digest comparison and a current TOTP step before any write (`reset.rs:124-150`); it then rechecks and, in one transaction, consumes the TOTP step, changes the password hash, deletes all of the person's sessions and deletes the code (`reset.rs:207-239`); unknown addresses create no record and receive the public response, with a 250 ms floor (`screens.rs:496-512`); delivery is a worker claim under a lease, and without an SMTP relay the worker runs the cleanup-only path (`worker/src/lib.rs:56-63`, `reset.rs:397`). Tested: supersession, reuse and session revocation (`install.rs:681`) and cleanup (`tests.rs:1530`). Token reuse is not a confirmed vulnerability.

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-17 | Medium | Evidence is missing for concurrent redemption of one code, expired, wrong-account and wrong-TOTP requests, an identical HTTP response for known and unknown addresses, SMTP-disabled behaviour, and reset throttling | `install.rs:681`, `tests.rs:1530` | Add those tests. The 250 ms floor is not proof of timing equivalence under database load; say so in the test |
| F-18 | Medium | Recovery denial of service. Any visitor who knows an address can post a request; it deletes the person's pending code and replaces it, so the real owner's code can be invalidated repeatedly before they use it | `reset.rs:89-105`, `screens.rs:496-512` | Track a mitigation before public deployment, for example a minimum interval between replacements per person, or keep the existing code until the new one is delivered. Needs a decision |
| F-19 | Low | Reset requests and confirmations use their own in-memory windows with the same design as sign-in, so F-01, F-02 and F-04 apply to them too: a restart or second replica clears them and a shared proxy address pools every visitor | `web/src/sessions.rs:34-37` | Resolve together with F-02. The 250 ms response floor (`screens.rs:503-512`) is not a substitute for throttling |

## 7. Further test gaps found in the second pass

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-20 | Low | No session-fixation router test and no test for sign-in racing a credential change, expiry or revocation | `core/src/actions/sessions.rs:64-68,122-129` | Add the router test described in section 1 |
| F-21 | Low | Origin checks are not tested per route, and the audited `GET` export routes (`/gdpr/export`, `/people/{id}/export`) have no explicit CSRF treatment | `web/src/sessions.rs:115-116,227-293` | For each state-changing route test a missing, foreign, `null` and duplicate origin with a valid session, and unchanged rows. Inventory every new route in each PR. Decide separately whether exports need a token |

## M1 gaps versus M2

M1 gaps to fix before sign-off: F-06 (the plugin-toggle and matrix cases), F-07, F-12, F-17, and the standing rule in F-09. F-02 and F-18 must be settled before any deployment behind a proxy or on the public internet. M1 sign-off is not given by this document.
Decide in M2 design: F-03 (TOTP for everyone), F-08 (role, group and team actions and the permission grid), F-11 (dark theme).
Hardening for M10: F-01, F-04, F-05, F-19, F-20, F-21 and the headers noted above.

## Housekeeping found on the way

- Decision records 0016 to 0022 are still "Proposed" although the code follows them. Accept or amend them. 0018 should be amended to state plainly that superadmin overrides an explicit refusal.
- The duplicate decision number 0023 is resolved on `main`: audit references became 0027. PR #41 still carries 0023 for reset-export retention and is not merged.
- This audit covers M1 acceptance only. Production go-live work (installer, backups and restore, TLS and trusted proxy, secrets, monitoring, signed releases and rollback) is tracked separately and does not count towards M1.

## Status after the follow-up PRs

Closed by tests (main at `3b782a5`): F-06 (plugin toggle, settings screen and admin export refused for a person without the capability, with nothing changed; signed-out requests refused), F-07 (a test fails if anything but `dispatch` can write an audit entry), F-12 (a missing label fails debug and test builds; every page renders with every key; the regional form shows non-default settings), F-17 (bad reset requests change nothing, concurrent redemption succeeds once, known and unknown addresses look the same, requests are throttled), F-20 (a supplied cookie is never adopted) and F-21 (every state-changing route refuses a missing, foreign, `null` or duplicate origin). The tests are in `crates/web/src/http_tests.rs` and `crates/core/src/actions/`.

Still open, with an owner:
- F-18 (a visitor can replace someone's pending reset code): needs a decision on the mitigation before public deployment.
- F-02, F-01, F-04, F-19 (limits behind a proxy and across restarts or replicas): belong with the production hardening work, not M1 tests.
- F-03, F-08, F-11: M2 design. F-05, F-13, F-14, F-10, F-15, F-16: Low, M10.
- F-09 stays a standing rule: the first plugin with a route or action ships with a switched-off test.
- ADRs 0016 to 0022 are still "Proposed" and need accepting or amending.

M1 sign-off is not given by this document.
