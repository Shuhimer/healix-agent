# Troubleshooting

Start with `healix doctor --online`, then `healix logs` or `-v`.

| Seen | Reason and remedy |
| --- | --- |
| `the credential is not available` | The variable of `env:NAME` is not set *for the daemon*. Restart it from a shell that has it, or use `file:`. |
| The model answers but never uses tools | The server does not offer tool calls. For vLLM: `--enable-auto-tool-choice --tool-call-parser ...`. |
| Tool calls fail with an OpenAI model | Use `kind = "openai"`. Its current models call tools only through the Responses API, which `openai_compatible` does not use. |
| An `openai_compatible` server rejects `max_tokens` | `max_tokens_field = "max_completion_tokens"` in the provider. |
| `another daemon already uses ...` | One daemon per data directory. `healix daemon status`, or use another `--home`. |
| A task is `interrupted` | It may have been changing something when the daemon died. `healix task show ID`, look at the result, then resume or cancel. |
| Nothing starts, `safe mode` | The daemon crashed repeatedly, and nothing is watched. `healix logs`, then `healix daemon restart`. |
| `whether that took effect is not known` | The daemon ended while it did this. Look at the result, then ask again if it is needed. |
| `the answer to ... would have ... MB` | Ask for less, such as `healix session history NAME --limit 20`. `healix session export` gives a conversation of any size if both sides are current. |
| `controlled by another client` | `/control` in the session, or attach with `--readonly`. |
| SSH: `host key verification failed` | Connect once with `ssh` and compare the key. |
| SSH: works by hand, not here | A passphrase or password is asked for. Use an agent. |
| Kubernetes: `several pods match` | Name one with `--pod`, or make the selector narrower. |
| Garbled Korean output of a program | `healix config set execution.encoding euc-kr`; on Windows prefer PowerShell 7. |
| Boxes look broken | `healix config set dashboard.ascii true`, or use a UTF-8 locale. |
| Service on Windows cannot read keys | It does not see user variables. Use `file:` or machine variables. |
| User service stops at logout (Linux) | `loginctl enable-linger`. |
| Service on macOS finds no programs of Homebrew, or no keys | Put them in `~/.healix/environment`, see [installation](../installation/README.md#as-a-service). |
| `the service does not stay up` (macOS) | The message ends with what the daemon said last. Correct that, then `healix service start`. |
| `cannot be a machine-wide service` | The program or a directory above it can be changed by others than root. Install it with `sudo sh install.sh --system`, see [installation](../installation/README.md#as-a-service). |
| `a daemon that this service did not start already uses ...` | `healix daemon stop`, then the command again. |
