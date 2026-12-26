#!/usr/bin/env bash
# Exercise gate.sh offline.
set -euo pipefail
cd "$(dirname "$0")"
all='{"jobs":[{"name":"gate","conclusion":null},{"name":"audit","conclusion":"failure"},{"name":"lint","conclusion":"success"},
  {"name":"changes","conclusion":"success"},{"name":"test (ubuntu-24.04)","conclusion":"success"},
  {"name":"test (macos-15)","conclusion":"success"},{"name":"package / macos-aarch64","conclusion":"skipped"}]}'
check() {
  local got=no
  if jq "$3 | .total_count //= (.jobs | length)" <<<"$all" | bash gate.sh "$2" > /dev/null 2>&1; then got=yes; fi
  [ "$got" = "$1" ] || { echo "$2 $3: expected $1, got $got" >&2; exit 1; }
}
unassigned='.jobs[5] += {"conclusion":"cancelled","steps":[],"runner_id":null}'
check yes true .
check yes true "$unassigned"
check no true "$unassigned | .jobs[5].runner_id=7"
check no true "$unassigned | .jobs[5].conclusion=\"failure\""
check no true "$unassigned | .jobs[5].name=\"test (windows-2025)\""
for i in 2 3 4 5; do
  check no true ".jobs[$i].conclusion=\"failure\""
  check no true ".jobs[$i].conclusion=\"skipped\""
  check no '' ".jobs[$i].conclusion=\"skipped\""
done
check no true 'del(.jobs[4])'
check no true 'del(.jobs[2])'
check no true '.total_count=99'
documents='.jobs[4].conclusion="skipped" | .jobs[4].name="test" | .jobs[5].conclusion="skipped"'
check yes false "$documents"
check no true "$documents"
check no '' "$documents"
check no false '.jobs[2].conclusion="skipped"'
check no false '.jobs[4].conclusion="failure"'
echo 'gate.sh works'
