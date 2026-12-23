# Skills

A skill is a Markdown file `NAME.md`, or a directory with `SKILL.md`, in
`skills/` next to the configuration, or in `.healix/skills/` or `.claude/skills/` of a workspace.

```markdown
---
name: nginx-recovery
description: Diagnose and recover nginx when it does not answer
version: 1
requires: [service-basics]
tools: [exec, remediate]
max_risk: R2
---
1. Check the configuration with `nginx -t` before anything else.
2. ...
```

In a directory the name may be left out; it is that of the directory.

The agent sees names and descriptions and loads the text when it fits.
`max_risk` lowers what may be done while the skill is in use; nothing in a
skill can raise it. You can also start one yourself: `/nginx-recovery the web server`.

```sh
healix skill validate ./nginx-recovery
healix skill install ./nginx-recovery
healix skill test nginx-recovery      # judges the text, runs nothing
healix skill rollback nginx-recovery  # the version installed before
```

`skill test` looks for steps, a way to verify, credentials, attempts to get around
the policy, and commands in code blocks that exceed `max_risk`.

An example: [examples/skills/disk-full](../../examples/skills/disk-full/SKILL.md).

Runbooks that HEALIX derives from incidents appear in `healix learning list`.
They are not used before you approve and activate them.
