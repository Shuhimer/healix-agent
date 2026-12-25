# First runs with real models, 2026-12-25

HEALIX 0.1.4 (commit 9a04f77 in its documents, the code of 6f948bc), Linux x86_64, provider
`openai-compatible`. Small projects made for this, few runs; this says what happened, not how
often it would.

| Model | Where | Input from the cache |
| --- | --- | --- |
| Qwen3 4B Instruct 2507, Q4_K_M | llama.cpp on this machine, processor only | 49%, 98%, 85% of three sessions |
| nvidia/nemotron-3.5-lightning:free | OpenRouter | 75% of 243k tokens in 28 requests |
| recursive/flint-v1.1:free | OpenRouter | 83% of 52k tokens in 9 requests |

Works:

- Reading, finding and mending an error, with all three requests in the right order (Qwen).
- `approval_propose` was used without being told, after a command had been refused (Qwen).
- Plan mode (Nemotron): it tried to edit first, was refused, proposed a plan, and worked after the yes.
  It noted a step, wrote code, tests and README, and corrected a test of its own that was wrong.
- An approval in advance for this work was used twice.
- A failure of the service (502) within an answer was repeated and the work went on.
- `doctor --online`, `/context` with the figures of the cache.

Does not work well:

1. Asked to list what needs approval before the person leaves, Nemotron called `plan_propose`
   twice, which was refused, and then wrote the list as text. Nothing could be approved from it. Flint
   had not proposed anything either when the run was stopped.
2. Flint called `exec` with `command` instead of `program` seven times, although the error shows the
   schema, until it loaded `shell`.
3. `git branch -a` and `git config --list` are taken for changes of the repository (R3), so the
   person is asked about them.
4. Nemotron read a directory with `read` once; the error named the right tool and it went on.

Not shown: OpenAI and Claude themselves, long work, compaction, subagents, pictures, work over night.
Several free models (GLM 5.3, Gemma 4, Particle 1) were overloaded and not tried.

## After the changes for 1 to 3

- 1: the same request to Nemotron, once, brought the list to choose from at once (three commands, R3), and
  they were approved. It then went on to `npm test`, which this project does not have.
- 2: only tested with the scripted model. The free requests of the day (50) were used up before Flint could
  be tried again.
- 3: `git branch -a`, `git remote -v`, `git tag -l` and `git stash list` only read by now (unit test).
  `git config --list` is still asked about on purpose: it can show credentials.
