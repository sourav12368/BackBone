#!/usr/bin/env bash
# Fails if a tracked file is somewhere AGENTS.md does not allow.
# Change the allowlists here only together with AGENTS.md and a decision record.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

root_files='^(README\.md|AGENTS\.md|CLAUDE\.md|UBIQUITOUS_LANGUAGE\.md|LICENSE|\.gitignore|\.editorconfig|\.gitattributes|\.dockerignore|\.env\.example|Cargo\.toml|Cargo\.lock|rust-toolchain\.toml|deny\.toml|rustfmt\.toml|clippy\.toml|package\.json|package-lock\.json|tailwind\.config\.(js|cjs|mjs|ts))$'
root_dirs='^(\.sqlx|crates|brand|migrations|deploy|scripts|docs|\.github)/'
github_files='^\.github/(workflows/[a-z0-9-]+\.yml|ISSUE_TEMPLATE/[a-z0-9-]+\.yml|pull_request_template\.md|CODEOWNERS|dependabot\.yml)$'
docs_files='^docs/([A-Z_]+\.md|decisions/(README\.md|[0-9]{4}-[a-z0-9-]+\.md)|advisor/LOG\.md|audits/M[0-9]+-[a-z0-9-]+\.md|design/.+|plugins/[a-z_]+\.md|assets/[a-z0-9-]+\.(svg|png|webp|jpg|mp4))$'
banned_names='(^|/)[^/]*(handover|transcript|session[-_]log|audit[-_]output)[^/]*$|(^|/)[^/]*[-_](final|copy|old|v[0-9]+)\.md$|(^|/)(TODO|NOTES|PLAN|REPORT)[^/]*\.md$'
banned_names_ci='(^|/)[^/]*(handover|transcript)[^/]*$'

fail=0
while IFS= read -r f; do
  if [[ "$f" == */* ]]; then
    [[ "$f" =~ $root_dirs ]] || { echo "Not allowed at top level: $f"; fail=1; continue; }
  else
    [[ "$f" =~ $root_files ]] || { echo "Not allowed at repo root: $f"; fail=1; continue; }
  fi
  if [[ "$f" == .github/* && ! "$f" =~ $github_files ]]; then
    echo "Not allowed in .github (GitHub config only, see AGENTS.md): $f"; fail=1
  fi
  if [[ "$f" == docs/* && ! "$f" =~ $docs_files ]]; then
    echo "Not an allowed docs path (see AGENTS.md): $f"; fail=1
  fi
  if [[ "$f" =~ $banned_names || "${f,,}" =~ $banned_names_ci ]]; then
    echo "Scratch, duplicate or misplaced file name (see AGENTS.md): $f"; fail=1
  fi
  dir="${f%/*}"
  if [[ "$f" == */* && "$dir" =~ [[:space:]] ]]; then
    echo "Space in folder name: $f"; fail=1
  fi
done < <(git ls-files)

if [[ $fail -ne 0 ]]; then
  echo
  echo "Layout check failed. Move the files above to where AGENTS.md says, or delete them."
  exit 1
fi
echo "Layout check passed."
