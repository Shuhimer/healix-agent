# Development guide

[한국어](ko/development.md)

How to change the code. How changes get into `main` is in
[CONTRIBUTING.md](../../CONTRIBUTING.md), how the parts fit together in
[ARCHITECTURE.md](../../ARCHITECTURE.md).

[Working in parallel with agents](parallel-work.md) · [For maintainers](maintainers.md)

## Run it without a model

The `mock` provider plays a script. Put these two files in an empty directory
and replace `/path` with it, here and below:

`settings.json`

```json
{
  "model": "mock/mock",
  "healix": {
    "providers": { "mock": { "kind": "mock", "models": ["mock"], "script": "/path/script.json" } }
  }
}
```

`script.json`

```json
[{"when": "slow", "step": 0, "text": "Working", "delay_ms": 2000, "tool_calls": [{"name": "glob", "arguments": {"pattern": "*"}}]},
 {"when": "slow", "step": 1, "text": "Done"},
 {"when": "", "text": "Hello"}]
```

`when` is looked for in the last prompt, `step` counts model calls in the turn. Then:

```sh
export HEALIX_HOME=/path          # keeps it away from your own installation
target/debug/healix run hi        # Hello
target/debug/healix               # a conversation
target/debug/healix dashboard
```

With a real model, use a separate `HEALIX_HOME` too: a newer version changes the
database, and an older one then refuses it.

## With a real model

CI has only scripted answers. `cargo xtask test-models` gives a real model four small pieces of work in temporary
directories (look something up, write a package, mend a program, go on after a refusal) and judges the files that are
there afterwards, not what the model says.

```sh
cargo xtask test-models --settings my-settings.json --runs 3 \
  --compare .harness/evidence/models/0.1.6-deepseek-v4.1-flash-1214.json --out now.json
```

- Of the settings only `model` and `healix.providers` are used. Write the key as `env:NAME`. The settings are copied
  into a temporary directory that is removed at the end, but not if the command is killed.
- It costs money, and what the model writes runs on this machine with your rights. It is never part of `verify` or CI.
- `--program` takes another executable, for example of an earlier release. Needs `python3`.
- Models answer differently each time. Compare the same model with several runs, and look into a failure
  before calling it one of the program. Results of releases are in `.harness/evidence/models`.

### Check recall in one session

`cargo xtask test-models --settings my-settings.json --endurance-turns 20 --out recall.json`
runs only a paid recall check. Choose 2 to 100 turns. Leave out `--runs` and
`--only`. A new read-only test daemon allows one model step per turn and
disables automatic titles. A marker appears only in the first prompt. Each
answer must repeat it with the current turn number. The first wrong answer,
changed session, repeated task ID, incomplete save or failed command stops
the run. No turn is resubmitted. Each command has a ten-minute timeout.

Compare turn latency and reported usage in the JSON rows. The test excludes
the time spent collecting metrics from turn latency. Zero usage can mean
the provider did not report it. The report omits answer text. Use environment
references for keys and run only with a budget for the growing context.
A failed recall can reflect the model itself. This check does not measure
tool accuracy or prove uptime over multiple days.

## Find an error

- `-v` shows more on the terminal, `-vv` everything. The daemon writes to `$HEALIX_HOME/logs`;
  `healix logs` shows them.
- `healix events` shows what a session did, step by step.
- `healix daemon run --foreground` runs the daemon in this terminal and shows its log.
- `healix doctor` checks the installation.
- After a change of code, `healix daemon restart`: a running daemon stays the old program.

## Add a tool

1. A `Tool::new(category, name, description, schema)` in `crates/agent/src/tools`
   or `crates/ops/src/tools.rs`.
2. `assess` says what the call would do: risk, paths read and written, and a
   summary a person can judge. If you are not sure, take the higher risk. Whether it may run is decided by
   `policy.rs` alone.
3. A test through the agent loop (`crates/agent/tests/loop.rs`). A test there checks
   the contract of the tools of `crates/agent`; those of `ops` and `server` have none like it.

## Add a request to the protocol

1. The method in `crates/server/src/rpc.rs`, and its access (`Read` or `Write`)
   in `access` in the same file. A method without access does not exist.
2. The command in `crates/app`, and what the dashboard needs in `crates/tui`.
3. Changes must publish an event that carries the new state.
4. [protocol.md](../architecture/protocol.md). A client must bear a daemon that does not
   know the method yet: they are updated separately.

## Add a command

1. The grammar in `crates/app/src/cli.rs`. Commands about sessions belong to `Op`; they then
   work on local and remote daemons.
2. What it does: `ops.rs` for `Op`, `local.rs` for this installation.
3. Commands within a conversation (`/name`) are in `crates/app/src/chat`.
4. Its help in Korean: `help.` and the English text as the key, in both files of
   `crates/core/locales`. A test names what is missing.

## Add a text

A key in `crates/core/locales/en.toml` and the same in `ko.toml`; the code names
only the key. Errors of the daemon travel as English text and a key, and the client
translates them. Source comments are English.

## Change the database

1. `crates/storage/src/migrations/NNN_name.sql`, listed in `MIGRATIONS` in
   `crates/storage/src/lib.rs`. They only go forward.
2. Do not change a file that was in a release: databases of users have run it.
3. A backup is made by itself before a migration.

## Add a provider

`openai-compatible` covers most services by configuration alone. Another protocol is an
adapter in `crates/providers` with tests in `crates/providers/tests/wire.rs` against a local
server. The order of what is sent matters for the cache of the service
([ADR 45](../adr/0045-requests-that-a-cache-can-reuse.md)).

## Add a language

Copy `crates/core/locales/en.toml`, add the language to `Lang` and the
tables in `crates/core/src/i18n.rs`.

## Other systems

- What differs between them belongs in `crates/platform`.
- `cargo xtask lint --target x86_64-pc-windows-gnu` finds most mistakes for Windows from
  Linux (needs `rustup target add x86_64-pc-windows-gnu` and mingw-w64). Whether it works there
  only CI or Windows itself can show.
