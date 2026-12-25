# HEALIX

A coding agent for the terminal that can keep working when you leave. It is a
native program; this package picks the build for your system.

```sh
npm install -g @shuhimer/healix-agent
healix init
healix
```

| System | Processors |
| --- | --- |
| Linux, any distribution | x64, arm64 |
| macOS | x64, arm64 |
| Windows | x64, arm64 |

Models: OpenAI, Claude, and any server with an OpenAI-compatible API.

Settings are in a `settings.json` in the format of Claude Code;
`healix config import` takes yours over.

HEALIX tells you about a new version and asks whether to install it. `healix update` does
it at once, `healix config set updates.mode off` switches it off.

`npm uninstall -g @shuhimer/healix-agent` keeps configuration and data.

Documentation: <https://github.com/Shuhimer/healix-agent>
