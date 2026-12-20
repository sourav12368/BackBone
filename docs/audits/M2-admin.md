# M2 admin console and shell audit

Reviewed 6a019a6 on 2026-12-20 against the M2 definition in [BUILD.md](../BUILD.md). The evidence uses synthetic records, PostgreSQL 17 and a disposable installation. The publication decision remains with the owner and Claude.

## Owner journey

| Check | Verdict | Evidence |
| --- | --- | --- |
| Invite and assign a role at 360 px | Pass | `scripts/check-screens.cjs:304–355` creates a person, grants capabilities and assigns the role. |
| Restrict a plugin and compare previews | Pass | `scripts/check-screens.cjs:356–391` verifies that Leads disappears while My work remains visible. The preview exits without changing the signed-in person. |
| Find the changes in the activity log | Pass | `scripts/check-screens.cjs:402–425` matches the invitation, membership, restriction and preview references and checks that the invited person's name and email are absent. |

## Access and privacy

The following HTTP references are in `crates/web/src/http_tests.rs`.

| Area | Verdict | Evidence |
| --- | --- | --- |
| Navigation and themes | Pass | Lines 1628 and 1791 exercise plugin visibility and theme persistence. The browser checks cover 360, 768 and 1280 px. |
| People, roles and groups | Pass | Lines 1189, 2648 and 3240 exercise lifecycle protections, grants, membership, refusals and company boundaries. |
| Plugin switches and preview | Pass | Lines 2219, 3018 and 3675 exercise dependency warnings, restoration of grants and read-only preview. |
| Brand | Pass | Line 874 checks that a rejected update cannot partially change the kit. The owner-only action is documented at `docs/FUNCTIONS.md:66`. |
| Activity | Pass | Line 1859 checks company and owner scope, pagination and plain-language entries. |
| Privacy tools | Pass | Lines 568, 4046 and 4425 check access to registers, app privileges, rate limits and rejection of oversized downloads without a success audit. `scripts/check-screens.cjs:441–482` checks the PDF attachment and DPIA CSV. The mobile journey opens the erasure confirmation without submitting it. |

## Findings and fixes

| Severity | State | Evidence and resolution |
| --- | --- | --- |
| High | Fixed in #230 | Foreign targets could cross the company boundary. Four tests failed before the fix. Scoped lookups now refuse them. See `crates/web/src/http_tests.rs:2648`, `:3240` and `:3675`, and the deployed-role evidence on #230. |
| High | Fixed in #232 | A stale permission grid could remove an owner restriction. Preserve the switch decision across role edits and restore the underlying grant only on explicit restore. Regression at `crates/web/src/http_tests.rs:3018`. |
| High | Fixed in #236 | Failed renders could record success and cancellation could release capacity early. Recheck company and authority after rendering and retain the permit in the blocking job. See `crates/core/src/actions/tests/breach_register.rs:923–1122`. |
| Low | Investigated in #233 | A fixture sign-in failed intermittently. The test-only semaphore at `crates/web/src/http_tests.rs:202` limits concurrent hashes. Six later full runs passed. The original cause remains unconfirmed. Capture the exact failing assertion if it recurs. |

The breach test at `crates/core/src/actions/tests/breach_register.rs:1123` crosses the 72-hour boundary in both directions while preserving the original timestamp. DPIA tests at `crates/core/src/actions/tests/dpia_register.rs:77–369` cover decisions, validation, company isolation, refusal, revision immutability and app grants. Exporting a register sends no automatic notification.

## Verification and limits

No open critical or high findings in the reviewed scope. The local gate covered layout, formatting, locked build, Clippy with warnings denied, dependency policy, workspace tests, SQLx metadata and brand validation. The milestone PR records the exact head and output tails. Browser checks used Brave and axe on a fresh database. These checks do not establish production readiness or replace a manual accessibility review.

The owner accepted ADR 0029 and ADRs 0031–0035. The renderer exception applies only to the breach register. Backup retention, hold export, ADR 0023, background exports under #90 and M1 sign-off remain outside this audit.
