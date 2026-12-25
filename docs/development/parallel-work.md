# Working in parallel with agents

For people who let AI agents work on this repository. How people share the work is in
[CONTRIBUTING.md](../../CONTRIBUTING.md).

Parts that do not depend on each other are built at the same time by several
agents, each in a git worktree of its own. One coordinator, the session that a
person talks to, divides the work, merges it and answers for the result.

## Who does what

The agents are in `.claude/agents`. The model follows from how hard the task is:

| Agent | Model | For |
| --- | --- | --- |
| `scout` | haiku | looking up, reading documentation, summaries |
| `checker` | haiku | running checks, reading logs and CI |
| `builder-light` | sonnet | contained changes: texts, documentation, tests, small views |
| `builder` | opus | difficult logic: loop, sessions, concurrency, permissions, storage, protocol, recovery |
| `reviewer` | opus | the finished diff, before it is merged |

- In doubt about the logic take the stronger one; in doubt about security always.
- After two failed attempts, or when a task turns out harder than it looked, the
  next stronger one takes over with what is known so far.
- What takes a single search or a few lines is done without an agent.
- What `scout` found is checked at its source before a decision rests on it.

## How the coordinator works

1. Divide by files, not by topics. Two agents must not need to change the same
   part of a file. What depends on another part waits for it.
2. Commit first: a worktree starts from the default branch. Name the commit of your branch that
   each agent has to fast-forward to.
3. Give out in advance what would collide: the numbers of ADRs, migrations and
   tasks.
4. At most three builders at a time on a machine with 4 cores and 16 GB, each
   with `CARGO_BUILD_JOBS=2`. `scout` and `reviewer` do not count.
5. A task says what is wanted, how it is recognized as done, what is out of
   bounds, and what the others are working on.
6. Merge one branch after the other into your own branch, after `reviewer` has seen it.
   Run `cargo xtask verify` on the result of all merges: branches that pass alone
   may fail together.
7. Then add to CHANGELOG.md, push, open the pull request and watch CI. Only the coordinator does
   this. `reviewer` does not replace the approval of a person.

## How a builder works

- Check that the worktree has the commit that was named; if not, fast-forward.
- Stay within the task. Note other faults in the report instead of mending them.
- Leave CHANGELOG.md, PROGRESS.md and `.harness/state` to the coordinator.
  The task in `.harness/tasks`, texts in both languages, documentation and ADR
  belong to the change.
- Build with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
  CARGO_PROFILE_TEST_DEBUG=0`. Run the tests that concern the change while
  working, and format, lint and the fitting suites at the end.
- Commit on the branch of the worktree. Do not push, merge or publish.
- Delete `target` of the worktree at the end.
- Report: branch, commit, what was built, which commands ran with what result,
  what was **not** verified, and lines for the changelog.
