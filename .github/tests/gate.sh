#!/usr/bin/env bash
# Whether the jobs of a run, as GitHub lists them on standard input, allow a
# merge. $1 is what changes.sh said, and empty if it said nothing.
set -euo pipefail
bad=$(jq -r --arg code "${1:-}" '
  # Listed in parts, some could be missing.
  if .total_count != (.jobs | length) then "the list of jobs is not complete" else
  [.jobs[] | select(.name != "gate" and .name != "audit")]
  | (if any(.name == "lint") and any(.name == "changes") then empty else "lint or changes is missing" end),
    (if $code == "false" or any(.name == "test (ubuntu-24.04)") then empty else "the tests are missing" end),
    (.[] | (.name | test("macos")) as $mac
    | select(.conclusion != "success")
    # Only documents changed.
    | select((.conclusion == "skipped" and $code == "false" and .name != "lint" and .name != "changes") | not)
    # A pull request packages it in the job with the tests.
    | select((.conclusion == "skipped" and .name == "package / macos-aarch64") | not)
    # GitHub had no Mac. A person decides about that.
    | select(($mac and .conclusion == "cancelled" and (.steps | length) == 0 and (.runner_id // 0) == 0) | not)
    | "\(.name): \(.conclusion)")
  end')
if [ -n "$bad" ]; then
  echo "$bad" >&2
  exit 1
fi
echo 'nothing speaks against a merge'
