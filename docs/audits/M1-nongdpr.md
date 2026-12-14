# M1 audit: sign-in, access, brand, language and plugin switches

Scope: the non-GDPR parts of M1 in [BUILD.md](../BUILD.md), checked against the M1 definition of done, [AGENTS.md](../../AGENTS.md) and [CODING.md](../CODING.md). Read from `main` at `9a91933` plus the later fixes merged through #38. The GDPR work has its own reviews and is out of scope here. Findings that belong to M2 are marked so they are not counted twice.

Method: read the code and tests and ran nothing new; CI was green on every merged PR. Severity: Critical (breach or data loss now), High (will fail the definition of done or a security control), Medium (real weakness with a workaround), Low (polish or hardening).

## M1 definition of done

| Check | Verdict | Evidence |
| --- | --- | --- |
| A test signs in | Met | `sign_in_replay_and_sign_out`, `crates/core/src/actions/install.rs:637` |
| A person without a capability gets 403 from the screen and the action | Partly met | Action refusal is tested (`missing_or_insufficient_access_leaves_no_trace`, `tests.rs:1120`). The screen path returns 403 (`screens.rs:245`) but no test exercises any HTTP route for it. See F-06 |
| Every action writes exactly one audit entry | Met by construction, partly tested | One runner writes the entry (`mod.rs:291-305`); per-action tests assert counts. No test that fails when a new action skips it. See F-07 |
| Switching a plugin off removes its routes and menu | Partly met | Menu and the `/api/plugins/{id}` gate follow `plugin_state` (`plugins.rs:95-130`), tested in `owner_switches_are_atomic` (`tests.rs:1393`). No plugin has screens or routes yet, so nothing real is removed. See F-09 |
| An export zip contains all their rows | Not met until the open GDPR PRs merge | Reviewed separately (#24, #44, #48, #75) |

## 1. Sign-in and TOTP: partly met

Met: Argon2id with default parameters (about 19 MiB, 2 passes, OWASP minimum) in a blocking task with a concurrency cap (`sessions.rs:28-62`); an unknown email still runs a hash so timing does not reveal accounts (`sessions.rs:50`); random 32-byte tokens, only the SHA-256 digest is stored (`sessions.rs:22-26,64-72`); sessions expire after 8 hours; TOTP seeds are encrypted with XChaCha20-Poly1305 bound to the person (`sessions.rs:185-203`); one use per 30-second step (`sessions.rs:213-223`); `__Host-` cookie with Secure, HttpOnly, SameSite=Strict (`web/src/sessions.rs:26,149-154`); origin check on state-changing posts (`web/src/sessions.rs:140`); passwords of 15 to 256 characters; no default passwords, owner enrolled interactively (`cli/src/lib.rs:26-48`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-01 | Medium | Anyone can lock a person out. The per-account limit is eight attempts a minute counted on attempts, not failures, so eight bad posts for a colleague's email stop their sign-in for a minute, repeatably | `web/src/sessions.rs:44-72` | Count only failures for the account limit and key the account window by account and peer together, or add a short backoff instead of refusal. Review in M10 per decision 0017 |
| F-02 | Medium | The per-peer limit uses the socket address. Behind Caddy every user shares the proxy's address, so 60 sign-ins a minute applies to the whole company and per-address limits protect nothing | `web/src/sessions.rs:62-66`, decision 0017 | Add a trusted-proxy setting and read the forwarded address only from it. Add it before the first deployment behind Caddy |
| F-03 | Medium | Sign-in needs a TOTP row for everyone (`JOIN totp`), but M1 asks for TOTP for owner and admins only. A person without one can never sign in. There is no enrolment path for anyone but the owner | `sessions.rs:41` | Decide in M2 invite design: require TOTP for everyone and build enrolment, or make it role-based. Record it in a decision |
| F-04 | Medium | Four concurrent sign-ins hold all hash slots and later attempts are refused as "denied", so a handful of slow requests block sign-in for everyone | `sessions.rs:13,38` | Queue briefly instead of failing, and keep the per-peer limit upstream of the slot |
| F-05 | Low | Fixed 8-hour sessions: no idle timeout, no list of sessions, sign-out ends only the current one. TOTP accepts only the current 30-second window, so a slow clock fails | `sessions.rs:123,206` | Add an idle limit and allow one step of drift, with the replay guard kept. M10 hardening |

Other Low notes: no password-strength or breached-password check beyond length; hashes are never upgraded when parameters change; no global security headers beyond `nosniff`, no-store and a CSP on rendered pages (M10 covers headers, CSRF and lockout).

## 2. Roles, groups, capabilities, scopes and teams: partly met (data and resolution met, management is M2)

Met: tables and the capability view (`migrations/core/0004_scoped_access.sql:60-95`); precedence is explicit denial, then superadmin, then widest grant, with plugin-wide denial and a disabled plugin short-circuit (`mod.rs:102-152`, decision 0018); a scope request can never widen (`actions_cannot_widen_own_scope`); team scope includes the manager and ignores archived teams, tested (`tests.rs:1295`); a shared advisory lock serialises access changes (`mod.rs:85-99`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-06 | High | The 403 path has no HTTP-level test. `/settings/region` and `/api/plugins` are never called with a person who lacks the capability, so the "screen and action" half of the definition of done is unproven | `screens.rs:239-257`, `web/src/sessions.rs` tests | Add router tests that sign in a person without `admin.settings` and expect 403 from the screen and 403 from the toggle route |
| F-07 | Medium | Nothing stops a new action from skipping the audit entry or the shared runner | `mod.rs:291-305` | Add a test over `dispatch` that every `Action::NAME` produces exactly one audit row, or make the runner the only place that can insert audit rows |
| F-08 | M2 | No action creates or edits roles, groups, teams or grants, and there is no `core.role_save`; they exist only through SQL. CODING.md names these actions | `docs/FUNCTIONS.md` vs `crates/core/src/actions/` | Tracked by M2 (admin console). Do not count it against M1 |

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
| F-12 | Medium | A missing label renders as an empty string instead of failing: `unwrap_or_default` hides it, so a deleted key ships blank text | `screens.rs:39` | Add a test that renders every page and checks that each key it uses exists; or fail the build on a missing key |
| F-13 | Low | Action errors have no dictionary entries (`action.denied` and the rest), so each screen maps statuses by hand, and every error page is titled "Settings unavailable" | `screens.rs:44,111-114`, `mod.rs:21-40` | Add `action.*` labels and one error page that picks its title from the key |
| F-14 | Low | `<html lang="en-GB">` and the zone list are fixed rather than read from company settings | `screens.rs:118`, `settings.rs:4` | Read them from the saved company settings when a second locale is added |

## 5. Plugin registry and switches: partly met

Met: nine manifests are compiled in and validated at start-up with a consistency test (`plugin.rs:49-152`); enabling checks prerequisites and disabling checks dependants, both refused with the blocking list (`plugins.rs:33-67`); only a superadmin can switch, with one audit entry and an event; a disabled plugin denies reads and actions and drops out of the menu (`plugins.rs:95-130`).

| ID | Severity | Finding | Evidence | Fix |
| --- | --- | --- | --- | --- |
| F-09 | Medium | "Removes its routes" is unproven. Plugins have a manifest only, no routes, so there is nothing to remove. The first plugin with a route must come with a test that its route returns 404 or 403 while switched off | `crates/plugins/*/plugin.toml` | Make that test part of the definition of done for M3 |
| F-15 | Low | Manifests are compiled in with `include_str!`, so "loaded at start-up" means "built in"; adding a plugin needs a rebuild, which suits one install per client | `plugin.rs:49-60` | Say so in PLUGINS.md |
| F-16 | Low | Every action takes a shared advisory lock and access-changing actions take the exclusive one, so a slow erase or toggle stalls all actions for its duration | `mod.rs:85-99` | Keep access-changing actions short; revisit at the M10 load test |

## M1 gaps versus M2

M1 gaps to fix before sign-off: F-06, F-07, F-12, F-09 (as a standing rule), and F-02 before any deployment behind a proxy.
Decide in M2 design: F-03 (TOTP for everyone), F-08 (role, group and team actions and the permission grid), F-11 (dark theme).
Hardening for M10: F-01, F-04, F-05 and the headers noted above.

## Housekeeping found on the way

- Decision records 0016 and 0017 are still "Proposed" although the code follows them. Accept or amend them.
- Two open PRs both add a decision numbered 0023 (#41 and #58). Renumber one before merging.
