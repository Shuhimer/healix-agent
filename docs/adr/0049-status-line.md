# 0049. Status line

Status: accepted

## Situation

The line under the input was fixed. Claude Code runs a program of the person for
it (`statusLine`), Codex, Gemini CLI and Copilot CLI let people choose from a list
of items, and Copilot CLI has both. Settings of Claude Code are meant to work here
as they are.

## Decision

- Both: items (`healix.status_line.items`, `/statusline`) and a program, under
  the key and with the JSON of Claude Code. The items stay visible under the
  output of the program.
- What is not known is left out or `null`, above all costs. HEALIX has no prices.
- The program runs on the side of the terminal, not in the daemon: it is about
  what this person sees, and nothing on another computer is started for looks.
- It is a program that starts by itself, so it follows the rules of hooks: only
  from the person's own file, without the variables that hold credentials, off
  with `disableAllHooks`, and marked as a child of the agent, so that it cannot
  operate the daemon.
- Only colors of its output reach the terminal. The rest could move the cursor or
  imitate an approval.
- That the agent asks less than usual is shown even if the mode was not chosen.
- One run at a time. A change during a run starts the next one afterwards; Claude
  Code cancels instead. A slow program would never finish here while much happens.
- The branch is read from `.git/HEAD`. Running git for a look at every change costs
  more, and runs what the configuration of a repository names. A `.git` file that
  leads to another computer is not followed.
- Odd values in `statusLine` are corrected or noted. Looks are no reason to refuse
  a settings file.

## Consequences

Sessions on another computer show no branch. Version 0.1.3 and older refuse a
settings file with `healix.status_line`.
