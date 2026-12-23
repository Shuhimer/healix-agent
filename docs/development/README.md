# Development

## Try it without a model

The `mock` provider plays a script:

```json
{
  "model": "mock/mock",
  "healix": {
    "providers": { "mock": { "kind": "mock", "models": ["mock"], "script": "/path/script.json" } }
  }
}
```

```json
[{"when": "slow", "step": 0, "text": "Working", "delay_ms": 2000, "tool_calls": [{"name": "glob", "arguments": {"pattern": "*"}}]},
 {"when": "slow", "step": 1, "text": "Done"},
 {"when": "", "text": "Hello"}]
```

`when` is looked for in the last prompt, `step` counts model calls in the turn.
Use `HEALIX_HOME=/tmp/somewhere` to keep it away from your own installation.

## Add a tool

1. A `Tool::new(category, name, description, schema)` in `crates/agent/src/tools`
   or `crates/ops/src/tools.rs`.
2. `assess` says what the call would do: risk, paths read and written, and a
   summary a person can judge.
3. A test through the agent loop (`crates/agent/tests/loop.rs`). One test checks
   the contract of every registered tool.

## Add a request to the protocol

1. The method in `crates/server/src/rpc.rs`, and its access (`Read` or `Write`)
   in the same file. A method without access does not exist.
2. The command in `crates/app`, and what the dashboard needs in `crates/tui`.
3. Changes must publish an event that carries the new state.

## Add a language

Copy `crates/core/locales/en.toml`, register it in `crates/core/src/i18n.rs`.

## Windows from Linux

`cargo xtask lint --target x86_64-pc-windows-gnu` finds most mistakes. Running
it needs Windows; the CI workflow does that for every push.

GitHub sometimes has no free macOS machine and cancels those jobs after about 15
minutes. Run them again once (`rerun-failed-jobs`). If there is still none, that
CI counts without macOS, and what is recorded says that macOS was not tested.
A job that ran on macOS and failed is a failure like any other.
