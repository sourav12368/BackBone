# M3 My Work and Projects audit

Reviewed 8632509 (`milestone/M8`, which contains M3) on 2026-12-23 against the M3 definition in [BUILD.md](../BUILD.md). Tests use synthetic records. This audit reads the tests and code and reruns the full local gate; the browser evidence is the M3 thread's pass (see limits). The publication decision stays with the owner.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| A recurring duty creates tasks on schedule | Pass | `crates/app/src/scheduled_duties_tests.rs:80` makes one task, one event and one audit entry; `crates/plugins/my_work/src/scheduled/tests.rs:165` shows a changed duty or withdrawn go-ahead creates nothing. |
| A task overdue by one day is at the top of My Work and in the manager's team view | Pass | `crates/app/src/overdue_flow_tests.rs:73` (shows first, appears to the manager, goes when done); `crates/app/src/my_work/tests.rs:4546` (order, company timezone and week start under the app role). |
| Board drag and drop works without a page reload | Pass with a limit | The move is one action (`crates/plugins/projects/src/actions/board/tests.rs:64`, `screens/tests.rs:233`). The drag code is `crates/web/src/board.js`, served at `/assets/board.js` (`sessions.rs:178`). The no-reload behaviour itself is browser-only; it was shown in the author's browser walkthrough and the M3 thread's final pass, not rerun by me. |
| Files are stored on a volume and served through a permission check | Pass | Quarantine, scan and promote in `crates/core/src/actions/files.rs`; uploads are checked before the plugin sees them (`crates/web/src/http_tests.rs`, plugin upload test). |
| List, board and calendar views, checklists, comments, time logs | Pass | Screens `list`, `board`, `calendar` at `crates/plugins/projects/src/screens.rs:868–869`; forms for checklist, comment and time log are posted through the registry (`screens.rs`, `only(&["task","worked_on","minutes"])`). |

## Access and company boundary

Every table action binds to the actor's company and the least-privilege app grants are verified by `scripts/check-role-grants.sh` (My Work and Projects sections). Cross-plugin reads go through the closed `core::calls` list (decision 0041).

## Local follow-up since the audit

The member picker now uses active teammates or existing project members (`projects/src/queries.rs`, `company_people`). The new-duty screen checks the grant before showing the form (`app/src/my_work/duties.rs`).

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| Low | Open, reported earlier by the M3 build thread and not rechecked in this pass | The people picker lists every colleague of the company to anyone holding `projects.edit`. Limit it to the project's members or the caller's team. |
| Low | Open, same source | `/app/my_work/duties/new` shows the form to someone without the duties grant; the save is refused, so no data is exposed. Hide the form. |
| Low | Accepted, same source | My Work lags about two seconds behind a task change because the in-process worker polls. Acceptable; note for the load test. |

## Verification and limits

No open critical or high findings. Local gate on 8632509: layout, `cargo fmt --check`, locked build, Clippy with warnings denied, 876 workspace tests with 0 failures, brand check and the role-grants script all passed. GitHub Actions is blocked by billing, so no hosted run exists. Browser pass: the M3 thread ran a real-browser pass on this head on 2026-12-23 (restricted app role, row-level security on, 390 px width, axe on 42 page views: 0 serious or critical, no permission errors in the app log, a real-Chromium form post to five plugin actions accepted). I did not rerun it; I rely on that thread's report. Email delivery could not be tested because it needs a real TLS mail relay.
