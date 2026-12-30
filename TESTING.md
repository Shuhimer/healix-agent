# Tests

| Layer | Where | What is real |
| --- | --- | --- |
| Unit | `crates/*/src` | the function |
| Wire | `crates/providers/tests` | HTTP against a local server that behaves like the services |
| Agent | `crates/agent/tests` | loop, tools, files and processes; the model is scripted |
| Server | `crates/server/tests` | protocol, sessions, tasks, crash and restart of the server object |
| Operations | `crates/ops/tests` | sockets, files, programs, time |
| Dashboard | `crates/tui/tests` | state and drawing on a test screen |
| End to end | `crates/app/tests` | the executable, its daemon, `kill -9`, a pseudo terminal (ConPTY on Windows) |
| Remote | `crates/app/tests/ssh.rs`, `kubernetes.rs` | OpenSSH, a kind cluster with the example manifests |
| Service | `crates/app/tests/service.rs` | systemd, launchd, the Windows Service Control Manager |
| Installation | `cargo xtask test-install`, CI | archive, deb, rpm, MSI |
| Load | `cargo xtask test-dashboard-scale`, `measure`, `soak` | release build |

Tests that need something special are `#[ignore]`d with the reason and have a
command of their own; that command fails if no test ran. The model is always
the scripted mock, so **no real language model is part of any test**.

## Which tests

`cargo xtask verify` is the gate before a push: format, lint, all tests, documents. While
you work, run what fits, or one test by name:

```sh
cargo test -p healix-agent --test loop file_work     # part of the name
```

| Changed | Run |
| --- | --- |
| `core`, `storage`, a function | `cargo xtask test` |
| `agent`: loop, tools, policy | `cargo test -p healix-agent` |
| `providers` | `cargo test -p healix-providers` |
| `server` | `cargo test -p healix-server`, `cargo xtask test-recovery` |
| `ops` | `cargo xtask test-operations` |
| `tui` | `cargo xtask test-dashboard` |
| `platform` | `cargo xtask test-platform`, and `lint --target x86_64-pc-windows-gnu` |
| `app`, `client`, texts | `cargo xtask test` and `test-e2e` |
| Documents, `.harness` | `cargo xtask harness-check` |

The commands of `cargo xtask` build the tests of the whole workspace once and run them from
there. `cargo test -p` chooses other features of the dependencies and builds a part of
them again, so mixing both costs time.

These change or need something:

```sh
cargo xtask test-remote                      # needs sshd; uses a private one on loopback
HEALIX_TEST_KUBECONFIG=... HEALIX_TEST_IMAGE=healix:test \
  cargo xtask test-remote --kubernetes       # a disposable cluster
sudo HEALIX_TEST_DISPOSABLE=1 cargo xtask test-service   # installs a service; on macOS also without sudo
cargo xtask soak --seconds 3600
```

The soak test matches every accepted task ID to its session and prompt after
restarts. Once a CLI view fills (10,000 tasks or 5,000 monitor events), it
also reads the disposable database in read-only mode to account for older
records. Run `cargo test -p healix --test operations repeated_crashes_preserve`
for a shorter recovery check. It kills the daemon twice and injects an
incomplete UTF-8 record between runs, then checks earlier results, committed
bytes and the exported conversation.

## Writing tests

Wait for a state, never for a time. Use `Env` in `crates/app/tests/common`: it
has its own home with a Korean name and a space, and cleans up its daemon. A
test for a security rule asserts the refusal and that nothing changed.

Results per platform are in [PROGRESS.md](PROGRESS.md).

### Sparse replies and recall contention

On Linux, install pexpect in a test environment, build the release executable
and run `python3 scripts/interactive-latency.py target/release/healix`.
The script creates an isolated home, starts a loopback SSE fixture and checks
one request per turn. It reports median and p95 milliseconds after warm-up
for Enter to HTTP receipt and first fragment to PTY output. Compare the same
build profile and hardware. Neither interval measures inference.
