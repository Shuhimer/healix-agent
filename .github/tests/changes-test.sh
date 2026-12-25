#!/usr/bin/env bash
# Exercise changes.sh in a repository of its own.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
git init -q
git config user.email test@example.com
git config user.name test
git config commit.gpgsign false
check() {
  git add -A
  git commit -qm change
  got=$(GITHUB_EVENT_NAME=$1 GITHUB_BASE_REF=${4:-main} bash "$here/changes.sh" 2> /dev/null)
  [ "$got" = "code=$2" ] || { echo "$3: expected $2, got $got" >&2; exit 1; }
}
mkdir -p docs .harness/tasks src
echo 1 > src/a.rs
check pull_request true 'no parent'
echo 1 > docs/a.md
echo 1 > .harness/tasks/t.json
check pull_request false 'documents'
echo 2 > docs/a.md
check push true 'not a pull request'
echo 4 > docs/a.md
check pull_request true 'another base' feature
echo 3 > docs/a.md
echo 2 > src/a.rs
check pull_request true 'both'
git mv src/a.rs src/a.md
check pull_request true 'code that became a document'
mkdir -p src
echo 1 > src/harness.md.rs
check pull_request true 'a name that only looks like one'
echo 'changes.sh works'
