# M7 WhatsApp and Reports audit

Reviewed 8632509 (`milestone/M8`, which contains M7) on 2026-12-23 against the M7 definition in [BUILD.md](../BUILD.md) and decision 0046 (accepted by the owner on 2026-12-23). Synthetic records only. Nothing reached Meta or a real mail relay: sending uses the stand-in and a stand-in Graph client.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| A message to a number without opt-in is refused | Pass | `crates/plugins/whatsapp/src/scenarios.rs:116`. Consent and suppression are checked when queued and again when the worker claims the message; a STOP in between stops it (`scenarios.rs:870`). |
| An inbound message appears on the right lead | Pass | `crates/app/src/whatsapp_lead_tests.rs:75` (linked through the call `leads.lead_find_by_phone`). |
| The daily digest arrives with correct counts | Pass | `crates/plugins/reports/src/scenarios.rs:80` (counts) and `:553` (arrives by email with the right counts). |
| Webhook signature verified, forged deliveries store nothing | Pass | `scenarios.rs:354`. |
| STOP suppresses for good | Pass | `scenarios.rs:235`, `:386`. |
| Token handling and per-company live sending | Pass | The token is sealed; the worker reads the settings of the message's own company, so a second company cannot send with the first one's token (decision 0046, point 15); `scenarios.rs:742` sends through the Graph seam only for a live company with a token, `:483` fails plainly without a sender. |
| Least privilege | Pass | `scripts/check-role-grants.sh` covers whatsapp, reports and marketing consent grants. System runs use the closed `SYSTEM_ACTIONS` list (`crates/core/src/actions/system.rs`), now seven entries including the two finance runs. |

## Local follow-up since the audit

The opt-out notice and refusal landed in #428. The shared digest queue is in local commit `ac6763d` from #431. Both supersede the corresponding findings below. Languages and live delivery remain open.

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| Medium | Open | Live Meta sending and webhook handling were never run against Meta's real API (no credentials exist). Run one end-to-end test with a Meta test number before real use. |
| Medium | Open | STOP words are English only (`stop`, `unsubscribe`, `opt out`). A contact writing in another language is not suppressed by a plain reply. The owner must supply the list for the languages in use. |
| Low | Open, being fixed | In the browser pass, after a number is opted out the conversation still shows the reply, template and opt-out forms, and a reply is refused with the generic "You don't have access" page. Sending is correctly blocked; hide the forms and say why. |
| Low | Open | The reports digest sender is not yet on the shared outgoing queue (decision 0045); it keeps its own sender. Move it later with its own template. |

## Verification and limits

No open critical or high findings. Gate on 8632509 passed: 876 tests, 0 failures, role-grants and brand check. Browser pass: the M3 thread ran a real-browser pass on this head on 2026-12-23 (restricted app role, row-level security on, 390 px width, axe on 42 page views: 0 serious or critical, no permission errors in the app log, a real-Chromium form post to five plugin actions accepted). I did not rerun it; I rely on that thread's report. Email delivery could not be tested because it needs a real TLS mail relay. No check against the real Meta API.
