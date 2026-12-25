# Claude Code

The instructions for this repository are in [AGENTS.md](AGENTS.md).

@AGENTS.md

## Subagents

The person wants independent parts to be built in parallel, without being asked
each time. Use the agents in `.claude/agents` as
[parallel work](docs/development/parallel-work.md) says: `scout` and `checker` for
looking up, summaries and checks, `builder-light` for contained changes, `builder`
for difficult logic, `reviewer` before a pull request is ready.
