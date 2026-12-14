# Repository rules

How this repo is protected and how changes reach `main`. File placement rules are in [AGENTS.md](../AGENTS.md#where-files-go-enforced-by-ci).

## Branches

| Branch | Purpose |
| --- | --- |
| `main` | Always releasable. Only changed through pull requests |
| `issue-<n>-<slug>` | One branch per issue, written by Antigravity or a human |
| `claude/<topic>` | Docs and planning changes from Claude |

Delete a branch after its pull request merges.

## Branch protection for `main` (proposed)

Settings in GitHub: Settings, Rules, Rulesets, New branch ruleset, target `main`.

| Rule | Setting | Why |
| --- | --- | --- |
| Restrict deletions | On | `main` cannot be deleted |
| Block force pushes | On | History cannot be rewritten by any agent |
| Require a pull request before merging | On, 1 approval | No direct commits to `main` |
| Require review from Code Owners | On | The owner sees every change (see `.github/CODEOWNERS`) |
| Dismiss stale approvals when new commits are pushed | On | An approval covers what was reviewed, nothing added later |
| Require conversation resolution | On | Codex findings must be answered before merge |
| Require status checks to pass | `Layout and docs`, `Rust` | CI must be green |
| Require branches to be up to date | On | Checks run against current `main` |
| Allowed merge method | Squash only | One commit per issue on `main` |
| Bypass list | Empty | Rules apply to the owner too; change the ruleset if an emergency needs it |

Also in Settings, General: turn on "Automatically delete head branches", and turn off merge commits and rebase merging.

Note: GitHub does not let anyone approve their own pull request. If an agent opens pull requests under the owner's own account, the 1-approval and Code Owner rules would block every merge. Either give agents their own GitHub accounts (or GitHub Apps), or set required approvals to 0 and keep the other rules.

Note: rulesets and branch protection on a **private** repository need a paid GitHub plan (Pro, Team or Enterprise). On the free plan, the same rules are only advice, and CI plus CODEOWNERS are what remain.

## Merge checklist

1. CI green.
2. Codex review done, every finding answered.
3. Claude has checked the acceptance criteria.
4. Owner approves (Code Owner review).
5. Squash merge.
