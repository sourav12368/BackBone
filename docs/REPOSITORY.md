# Repository rules

How this repo is protected and how changes reach `main`. File placement rules are in [AGENTS.md](../AGENTS.md#where-files-go-enforced-by-ci).

## Branches

| Branch | Purpose |
| --- | --- |
| `main` | Always releasable. Only Claude merges milestone PRs here (via merge commit), plus exceptional owner-approved workflow PRs |
| `milestone/M<n>` | Integration branch per milestone. Codex merges audited issue PRs here; stacked `milestone/M<n+1>` branches from its head |
| `issue-<n>-<slug>` | One branch per issue (own worktree), written by an `agy` lane, `opencode` (`bug`/`fix`), or a human; draft PR targets `milestone/M<n>` |
| `claude/<topic>` | Docs and planning changes from Claude |

Delete an issue branch after it merges into its milestone branch, and delete `milestone/M<n>` after Claude merges it into `main`.

## Branch protection for `main` (temporary local gate ruleset)

Settings in GitHub: Settings, Rules, Rulesets, New branch ruleset, target `main`. **Agents must never change repository settings; only the owner configures these.**

| Rule | Setting | Why |
| --- | --- | --- |
| Restrict deletions | On | `main` cannot be deleted |
| Block force pushes | On | History cannot be rewritten by any agent |
| Require a pull request before merging | On, 0 approvals (temporarily) | No direct commits to `main`; 0 approvals while agents open PRs under the owner's shared GitHub account (GitHub blocks self-approval) |
| Require review from Code Owners | Off while sharing owner account | Same shared-account limitation; re-enable with 1 approval once agents use separate GitHub accounts or Apps |
| Dismiss stale approvals when new commits are pushed | On | Once approvals are enabled, an approval covers only what was reviewed |
| Require conversation resolution | On | Review findings must be answered before merge |
| Require status checks to pass | Off while Actions billing blocks runs | GitHub Actions fails with zero steps while billing is blocked; replaced by the local gate until Actions runs again (then require `Layout and docs`, `Rust`) |
| Require branches to be up to date | On | Checks run against current target branch |
| Allowed merge method | Merge commits for `milestone/M<n>` → `main`; squash for `issue-<n>-<slug>` → `milestone/M<n>` | Preserves milestone integration commits on `main` without rewriting history |
| Bypass list | Empty | Rules apply to the owner too; change the ruleset if an emergency needs it |

Also in Settings, General: turn on "Automatically delete head branches", and keep merge commits enabled for milestone PRs alongside squash merging for issue PRs.

Note: rulesets and branch protection on a **private** repository need a paid GitHub plan (Pro, Team or Enterprise). On the free plan, the same rules are only advice, and the local gate plus Claude's milestone verification remain the enforcement.

## Merge and evidence checklists

### Issue PR (`issue-<n>-<slug>` → `milestone/M<n>`)

1. Draft PR targets `milestone/M<n>` before audit and merge (existing stacked PRs must be retargeted to `milestone/M<n>` and merged in dependency order) using `.github/pull_request_template.md`.
2. Author runs the local gate on the head commit (`scripts/check-layout.sh`, `cargo fmt --check`, `cargo build --locked`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, `SQLX_OFFLINE=false cargo test --workspace`, `cargo sqlx prepare --workspace --check -- --all-targets`, `target/debug/backbone brand check`) and pastes step exit codes and output tails in the PR body.
3. Codex independently reruns the local gate on the reviewed head commit and completes the audit (bugs, security, nine rules, `FUNCTIONS.md`, glossary, brand kit); every finding answered.
4. For conflicts on unpublished issue work, ask the later author to rebase their unpublished work onto a fresh branch from the updated target and regenerate `Cargo.lock` (`cargo build`) and `.sqlx/` (`cargo sqlx prepare --workspace -- --all-targets`); never force-push or rewrite shared history.
5. Codex merges into `milestone/M<n>`.

### Milestone PR (`milestone/M<n>` → `main`)

1. Every `docs/BUILD.md` "Done when" box for `M<n>` is proved by a test name or `file:line`.
2. Local gate rerun on `milestone/M<n>` head with output tails and date; `docs/audits/M<n>-<area>.md` has 0 critical and 0 high open findings; `docs/FUNCTIONS.md`, `UBIQUITOUS_LANGUAGE.md`, and ADRs are current; owner stop-list items listed (`none` or explicit).
3. Evidence block posted on the milestone PR (labelled `needs-claude`) and milestone tracking issue.
4. Claude checks out `milestone/M<n>`, reruns the local gate on the reviewed head, spot-checks the audit against code, and merges to `main` with a **merge commit**.
5. For published milestones or fixes requested on `milestone/M<n>` with stacked `milestone/M<n+1>`, carry fixes forward via a reviewed merge PR—never rebase published/shared branches or force-push. Effective upon amendment PR merge; see proposed [decision 0030](decisions/0030-milestone-workflow.md).
