# 0038. Servers that a project proposes

Status: accepted

## Situation

`.mcp.json` lets a project name the MCP servers it needs. An entry is a command
line, and whoever can change the repository can change it. Opening a directory
must not run code from it.

## Decision

An entry is a proposal. A person answers for one directory and the content of
one entry, identified by a hash of the text as it is in the file. The client
sends the hash of what it showed, and the server compares it with the file. Any
change is a new question. Before a yes nothing is started, contacted or filled
in. A no also stops the server if it runs already.

Variables (`${NAME}`) are filled in after the approval. Secret references are
not, because `command:` would start another program. A server of the person's
own settings wins over one with the same name.

Such a server and its tools exist only for sessions in that directory. The
registry of tools therefore knows the directory of a tool.

Only an operator can answer. Processes that the agent started are observers.

`mcp` and `a2a` of the settings are read again when the file changes, so that
adding a server needs no restart. Other settings are not, since work that runs
relies on them.

## Consequences

The answer covers the command line, not the program behind it. A script inside
the project that it starts can change without a question; the documentation says
what approving means. A worktree is another directory and asks again.
