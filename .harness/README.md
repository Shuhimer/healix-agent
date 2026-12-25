# Harness

| | |
| --- | --- |
| `tasks/phase-N.json` | Work items; the format is in `templates/task.json` |
| `state/current.json` | Where the work stands and the next action |
| `evaluations/scenarios.json` | Acceptance scenarios, the tests that play them, and what they leave open |
| `evidence/` | Output of runs that cannot be repeated cheaply |

A task is written for a planned piece of work, not for every repair. Its criteria are agreed
on before the work and not lowered to fit the result. The pull request that does the work
adds tests, evidence and what stays open (`limitations`).

Phases: 0 foundations, 1 agent and models, 2 sessions and daemon, 3 operations, 4 remote
hosts, 5 dashboard, 6 packages and performance. An id is the letter that its file already uses
and the next free number.

States: pending, ready, in_progress, blocked, implemented (written and tested as
far as possible here), verified (observed where it matters), completed.
`cargo xtask harness-check` compares all of this with the repository.
