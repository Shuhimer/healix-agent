# HEALIX

A coding agent for the terminal that can keep working when you leave. It is a
native program; this package picks the build for your system.

```sh
npm install -g healix-agent
healix init
healix
```

| System | Processors |
| --- | --- |
| Linux, any distribution | x64, arm64 |
| macOS | x64, arm64 |
| Windows | x64, arm64 |

Models: OpenAI, Claude, and any server with an OpenAI-compatible API.

Before an upgrade or removal, stop the background daemon if you use it:

```sh
healix daemon stop
npm install -g healix-agent@latest
```

`npm uninstall -g healix-agent` keeps configuration and data.

Documentation: <https://github.com/Shuhimer/healix-agent>
