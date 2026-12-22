# Harness

| | |
| --- | --- |
| `tasks/phase-N.json` | Work items; the format is in `templates/task.json` |
| `state/current.json` | Where the work stands and the next action |
| `evaluations/scenarios.json` | Acceptance scenarios, the tests that play them, and what they leave open |
| `evidence/` | Output of runs that cannot be repeated cheaply |

States: pending, ready, in_progress, blocked, implemented (written and tested as
far as possible here), verified (observed where it matters), completed.
`cargo xtask harness-check` compares all of this with the repository.
