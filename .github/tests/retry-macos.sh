#!/usr/bin/env bash
# Exercise the exact workflow body offline. No token or GitHub connection.
set -euo pipefail
cd "$(dirname "$0")/../.."
export GITHUB_REPOSITORY=example/repo RUN_ID=42
unset GH_TOKEN GITHUB_TOKEN
body=$(sed -n '/^        run: |$/,$p' .github/workflows/retry-macos.yml | tail -n +2)
gh() {
  case "$*" in
    'api repos/example/repo/actions/runs/42/jobs?per_page=100') echo "$mock_jobs" ;;
    'api repos/example/repo/actions/runs/42') echo "$mock_run" ;;
    'api repos/example/repo/pulls/7') echo "$mock_pr" ;;
    'api -X POST repos/example/repo/actions/jobs/9/rerun') echo retry ;;
    *) echo "Unexpected API call $*" >&2; return 1 ;;
  esac
}
check() {
  local mock_jobs=$1 mock_run=$2 mock_pr=$3 result
  export mock_jobs mock_run mock_pr
  export -f gh
  result=$(bash -e -o pipefail -c "$body")
  [[ "$result" == "$4" ]] || { echo "Expected '$4', got '$result' for $jobs $run $pr" >&2; exit 1; }
}
jobs='{"total_count":2,"jobs":[{"id":9,"name":"test (macos-15)","conclusion":"cancelled","runner_id":null,"runner_name":null,"steps":[]},{"conclusion":"success"}]}'
run='{"run_attempt":1,"status":"completed","conclusion":"failure","pull_requests":[{"number":7}],"head_sha":"abc"}'
pr='{"state":"open","head":{"sha":"abc"}}'
check "$jobs" "$run" "$pr" retry
check "$(jq '.jobs[0].name="package / macos-x86_64"' <<<"$jobs")" "$run" "$pr" retry
for change in '.jobs[0].runner_id=2' '.jobs[0].runner_name="host"' '.jobs[0].steps=[{}]' \
  '.jobs[0].conclusion="failure"' '.jobs[0].name="lint"' '.jobs[1].conclusion="failure"' \
  '.jobs[1].conclusion="cancelled"' '.total_count=3'; do
  check "$(jq "$change" <<<"$jobs")" "$run" "$pr" ""
done
for change in '.run_attempt=2' '.conclusion="cancelled"' '.status="in_progress"' '.pull_requests=[]'; do
  check "$jobs" "$(jq "$change" <<<"$run")" "$pr" ""
done
check "$jobs" "$run" "${pr/abc/def}" ""
check "$jobs" "$run" "${pr/open/closed}" ""
