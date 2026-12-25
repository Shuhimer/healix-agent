#!/usr/bin/env bash
# Say `code=true` unless a pull request changes only documents and work items.
# The checked out commit is the merge with the target, which is its first parent.
# In doubt everything runs, and so it does for a pull request against another
# branch: its base can become main later without a new run.
set -euo pipefail
if [ "${GITHUB_EVENT_NAME:-}" = pull_request ] && [ "${GITHUB_BASE_REF:-}" = main ] &&
  files=$(git diff --no-renames --name-only HEAD^1 HEAD) && [ -n "$files" ] &&
  ! grep -qvE '^[^"]*\.md$|^\.harness/' <<<"$files"; then
  echo code=false
else
  echo code=true
fi
