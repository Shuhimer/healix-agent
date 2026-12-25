#!/usr/bin/env bash
# Say `code=true` unless a pull request changes only documents and work items.
# The checked out commit is the merge with the target, which is its first parent.
# In doubt everything runs.
set -euo pipefail
if [ "${GITHUB_EVENT_NAME:-}" = pull_request ] && files=$(git diff --no-renames --name-only HEAD^1 HEAD) && [ -n "$files" ] &&
  ! grep -qvE '^[^"]*\.md$|^\.harness/' <<<"$files"; then
  echo code=false
else
  echo code=true
fi
