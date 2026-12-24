# M8 Automation audit

Reviewed 8632509 (`milestone/M8`) on 2026-12-23 against the M8 definition in [BUILD.md](../BUILD.md) and decisions 0041 and 0042 (rules run as their creator; 0042 accepted by the owner on 2026-12-23). Synthetic records only.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| Five template rules run against test events with correct run history | Pass | `crates/plugins/automation/src/actions/tests.rs:188`. |
| A rule can only call actions its creator is allowed to call | Pass | Checked when the rule is saved (`actions/rules.rs:22`) and again each time it runs, as the creator through `Access::acting_for_rule` (`actions/tests.rs:294`); a lead step needs a lead event and the creator's grant (`:505`). |
| A failing rule lands in the dead-letter list without blocking others | Pass | `actions/tests.rs:244`. |
| Dry run shows the steps and writes nothing | Pass | `actions/tests.rs:382`. |
| Loops and floods are bounded | Pass | A rule cannot trigger itself (loop guard in `guard.rs`); runs per minute are capped and only one stopped run a minute is recorded (#425); step keys are a hash of run and step (#425). |
| Finance steps (payment reminder, amount owing) | Pass | Added in #420, tested in `crates/plugins/automation/src/actions/tests.rs` and `crates/app/src/automation_tests.rs`. |

## Local follow-up since the audit

Saving an existing task step keeps the assignee from the stored rule at that slot. New task steps use the editor. See `crates/app/src/automation.rs` and `automation_tests.rs`.

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| Low | Reported, not rechecked in this pass | The rule editor sets the assignee to whoever saves. The author said they would handle it. Recheck before the milestone goes to `main`. |
| Low | Open | The step-key change in #425 means an in-flight run retried across an upgrade could repeat one effect. Acceptable before launch; do not ship such a change after real data exists without a note. |

## Verification and limits

No open critical or high findings. Gate on 8632509 passed: 876 tests, 0 failures, role-grants (automation section) and brand check. Browser pass: the M3 thread ran a real-browser pass on this head on 2026-12-23 (restricted app role, row-level security on, 390 px width, axe on 42 page views: 0 serious or critical, no permission errors in the app log, a real-Chromium form post to five plugin actions accepted). I did not rerun it; I rely on that thread's report. Email delivery could not be tested because it needs a real TLS mail relay.
