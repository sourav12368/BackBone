## What this changes

<!-- One or two sentences. Link the issue: Closes #123 -->

## Acceptance criteria from the issue

- [ ] ...

## Checks

- [ ] Files are only where AGENTS.md "Where files go" allows; no notes, reports or plans added (`scripts/check-layout.sh` passes)
- [ ] Every new or changed action goes through the action layer with a permission check and an audit entry
- [ ] Tests added or updated; `cargo test` passes
- [ ] `cargo clippy -- -D warnings`, `cargo fmt --check`, `cargo deny check` pass
- [ ] Database migration is expand-only (old version still runs against it), or the PR explains the contract step
- [ ] New words on screen are in UBIQUITOUS_LANGUAGE.md
- [ ] Screens checked at 360 px, 768 px and 1280 px; axe reports no serious issues
- [ ] docs/FUNCTIONS.md updated for new or changed actions

## Reviewer notes (Codex)

<!-- Bugs, security, rule breaks found, and how they were resolved -->
