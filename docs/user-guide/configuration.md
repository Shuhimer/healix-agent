# Configuration

One TOML file; `healix config path` prints where. Everything has a default, so
the file holds only what differs. `healix config validate` finds mistakes,
unknown keys included, and `healix config set KEY VALUE` changes a value and
keeps comments. A complete example is [examples/config.toml](../../examples/config.toml).

Keys and passwords are never values here but **references**: `env:NAME`,
`file:/path` or `command:program args`. The daemon reads the file when it
starts; use `healix daemon restart` after a change. Running work continues.

Notification channels are tables `[notifications.channels.NAME]` with a `type`:

| Type | Keys |
| --- | --- |
| `console`, `desktop` | |
| `webhook` | `url`, `headers` |
| `slack`, `teams` | `url` |
| `telegram` | `token`, `chat_id`, `api_base` |
| `email` | `host`, `port`, `from`, `to`, `username`, `password`, `security` (`starttls`, `tls`, `none`) |

and for each of them `min_severity` (`P0` to `P4`), `enabled` and `language`.
`url`, `token` and `password` are references.

## [language]

`en`, `ko`, or `auto` for the language of the conversation.

| Key | Default | Meaning |
| --- | --- | --- |
| `interface` | `"en"` |  |
| `conversation` | `"auto"` |  |
| `notification` | `"auto"` |  |
| `report` | `"auto"` |  |
| `fallback` | `"en"` |  |

## [model]

`tasks` keys: `investigate`, `summarize`, `report`, `subagent`; values are `provider/model`.

| Key | Default | Meaning |
| --- | --- | --- |
| `provider` |  |  |
| `name` |  |  |
| `fallback` |  | Tried in order when the selected model is unavailable. |
| `tasks` |  | Keys: `investigate`, `summarize`, `report`, `subagent`. |

## [providers.NAME]

| Key | Default | Meaning |
| --- | --- | --- |
| `kind` | `"openai_compatible"` | `openai_compatible`: any server with the Chat Completions API. `openai`: OpenAI itself, through its Responses API. `anthropic`: Claude. |
| `base_url` | `""` | Needed for `openai_compatible`; the others know their address. |
| `api_key` |  | Secret reference: `env:NAME`, `file:/path` or `command:prog args`. |
| `models` | `[]` |  |
| `headers` | `{}` |  |
| `context_window` | `128000` |  |
| `max_output_tokens` | `8192` |  |
| `temperature` |  |  |
| `supports_tools` | `true` |  |
| `supports_streaming` | `true` |  |
| `max_tokens_field` | `"max_tokens"` | Name of the output limit field for `openai_compatible`; some servers want `max_completion_tokens`. |
| `extra_body` |  | Extra top-level request fields, merged verbatim. |
| `request_timeout_secs` | `600` |  |
| `idle_timeout_secs` | `120` | Longest silence tolerated in the middle of a stream. |
| `max_retries` | `4` |  |
| `script` |  | Script file for `kind = "mock"`. |
| `max_concurrency` | `4` | Simultaneous requests to this provider; a local inference server often needs a low value. |

## [agent]

Limits of one turn.

| Key | Default | Meaning |
| --- | --- | --- |
| `max_steps` | `60` |  |
| `max_turn_tokens` | `2000000` |  |
| `max_turn_secs` | `3600` |  |
| `compact_at` | `0.75` | Fraction of the context window that triggers compaction. |
| `keep_recent` | `12` | Recent messages always kept verbatim by compaction. |
| `max_result_bytes` | `24000` | Largest tool result placed in model context; the rest goes to a file. |
| `max_parallel_tools` | `6` |  |
| `max_identical_calls` | `3` | Identical tool calls allowed in one turn before the loop guard acts. |
| `max_subagents` | `4` |  |
| `instructions` | `""` | Extra instructions appended to the system prompt. |

## [execution]

`auto` uses a running daemon and otherwise works in this process. `standalone` never uses the daemon, `daemon` requires it.

| Key | Default | Meaning |
| --- | --- | --- |
| `default_mode` | `"auto"` | `auto`, `standalone` or `daemon`; see the user guide. |
| `auto_start_daemon` | `false` |  |
| `auto_resume_session` | `false` | Continue the latest session of the current directory instead of starting a new one. |
| `shell` | `"auto"` | `auto`, or a shell name reported by `doctor`. |
| `encoding` | `"auto"` | `auto`, or an encoding label such as `euc-kr`. |
| `timeout_secs` | `120` |  |
| `max_timeout_secs` | `3600` |  |
| `max_output_bytes` | `8388608` | Bytes captured per stream; output beyond this is discarded. |
| `max_background` | `16` |  |
| `scrub_env` | `["*_API_KEY", "*_SECRET", "*_SECRET_*", "*_TOKEN", "*_PASSWORD"]` | Variables removed from child environments, in addition to those named by secret references. `*` matches any suffix or prefix. |

## [policy]

See [SECURITY.md](../../SECURITY.md).

| Key | Default | Meaning |
| --- | --- | --- |
| `profile` | `"interactive"` | Profile for interactive use. |
| `daemon_profile` | `"supervised"` | Profile for work the daemon starts by itself. |
| `allow_tools` | `[]` | If not empty, only these tools exist (glob patterns). |
| `deny_tools` | `[]` |  |
| `write_paths` | `[]` | Directories the file tools may write to, besides the workspace. |
| `deny_paths` | `["**/.ssh/**", "**/.gnupg/**", "**/.aws/credentials", "/etc/shadow*", "**/id_rsa*", "**/id_ed25519*"]  ` | Paths (globs) the agent may neither read nor write. |
| `restrict_reads` | `false` | Restrict file reads to the workspace, `write_paths` and artifacts. |
| `auto_accept_edits` | `false` | Do not prompt for file edits inside the workspace. |
| `commands` | `[]` | Commands an operator classifies explicitly. First match wins. |
| `allow_hosts` | `[]` | Hosts network tools may reach (globs); empty means any public host. |
| `allow_private_hosts` | `true` | Allow network tools to reach loopback and private addresses. |
| `approval_timeout_secs` | `900` |  |

## [policy.commands]

A list: `[[policy.commands]]`.

| Key | Default | Meaning |
| --- | --- | --- |
| `program` |  | Program name without directory or `.exe`. |
| `args` |  | Glob per leading argument. A rule only matches when the command has exactly this many arguments, unless `any_args` is set. |
| `any_args` |  |  |
| `risk` |  | `R0` to `R5`. |

## [daemon]

| Key | Default | Meaning |
| --- | --- | --- |
| `operators` | `[]` | Local accounts besides the daemon's own that may control it (Unix). |
| `observers` | `[]` | Local accounts that may only watch (Unix). |
| `max_investigations` | `2` |  |
| `investigation_cooldown_secs` | `300` |  |
| `memory_soft_mb` | `1024` | Resident memory above which new investigations are refused. |
| `memory_hard_mb` | `2048` | Resident memory above which the daemon exits for its supervisor to restart. |
| `stall_secs` | `120` |  |
| `shutdown_grace_secs` | `15` |  |
| `safe_mode_after` | `4` | Unclean starts within ten minutes that trigger safe mode. |

## [limits]

| Key | Default | Meaning |
| --- | --- | --- |
| `max_sessions` | `64` |  |
| `max_running_tasks` | `6` |  |
| `reserved_tasks` | `2` | Slots only `critical` and `high` tasks may use. |
| `max_queued_tasks` | `500` |  |
| `max_llm_requests` | `8` | Simultaneous requests across all model providers. |
| `max_monitors` | `200` |  |
| `max_clients` | `64` |  |
| `event_batch` | `200` | Events sent to a client in one batch. |
| `max_delegation_depth` | `3` | How deep sessions and subagents may delegate work. |

## [storage]

| Key | Default | Meaning |
| --- | --- | --- |
| `event_retention_days` | `30` |  |
| `session_retention_days` | `180` |  |
| `audit_retention_days` | `365` |  |
| `artifact_quota_mb` | `512` |  |
| `log_files` | `14` |  |
| `log_level` | `"info"` |  |

## [notifications]

| Key | Default | Meaning |
| --- | --- | --- |
| `channels` | `{}` |  |
| `max_retries` | `4` |  |
| `dedup_secs` | `300` |  |
| `escalate_after_secs` | `900` | Re-notify `escalation_channels` if a P0/P1 incident is not acknowledged. |
| `escalation_channels` | `[]` |  |

## [remediation]

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` |  |
| `max_total_per_hour` | `10` | Limit across all actions, a brake on cascading restarts. |
| `actions` | `[]` |  |

## [remediation.actions]

A list: `[[remediation.actions]]`. `command` and `verify` are required.

| Key | Default | Meaning |
| --- | --- | --- |
| `name` |  |  |
| `description` |  |  |
| `command` |  | Program and arguments, run without a shell. |
| `resource` |  | Lock name; two actions on one resource never overlap. |
| `precondition` |  | Must exit 0 before the action runs. |
| `verify` |  | Must exit 0 for the action to count as a recovery. |
| `rollback` |  |  |
| `max_per_hour` |  |  |
| `cooldown_secs` |  |  |
| `timeout_secs` |  |  |
| `verify_attempts` |  |  |
| `verify_delay_secs` |  |  |
| `idempotent` |  | Safe to run again after an interruption. |

## [reports]

| Key | Default | Meaning |
| --- | --- | --- |
| `narrative` |  | Add a model-written interpretation when a provider is available. |

## [mcp.NAME]

A server with `command` or `url`.

| Key | Default | Meaning |
| --- | --- | --- |
| `command` | `[]` | Program and arguments of a stdio server. |
| `url` | `""` | Streamable HTTP endpoint; used when `command` is empty. |
| `env` | `{}` |  |
| `auth_token` |  | Secret reference sent as a bearer token to an HTTP server. |
| `enabled` | `true` |  |
| `risk` | `"R3"` | Risk class of this server's tools unless overridden. |
| `tool_risk` | `{}` |  |
| `timeout_secs` | `60` |  |

## [profiles.NAME]

Defaults for new sessions of a kind. Extends a built-in profile of the same name.

| Key | Default | Meaning |
| --- | --- | --- |
| `instructions` |  |  |
| `tools` |  | Tool name patterns; empty means every tool. |
| `deny_tools` |  |  |
| `model` |  | `provider/model`. |
| `temperature` |  |  |
| `max_output_tokens` |  |  |
| `permission` |  | Requested permission profile; never exceeds what `[policy]` permits. |
| `skills` |  | Skills loaded from the start. |
| `memory` |  |  |
| `priority` |  |  |
| `max_steps` |  |  |
| `max_turn_secs` |  |  |
| `token_budget` |  | Total tokens the session may ever use. |
| `notify` |  | Notify through the configured channels when a background task ends. |

## [remotes.NAME]

`transport` is `ssh`, `kubernetes` or `command`. `healix remote add` writes these.

| Key | Default | Meaning |
| --- | --- | --- |
| `transport` |  |  |
| `description` |  |  |
| `environment` |  | `development`, `staging` or `production`; shown wherever the host is. |
| `disabled` |  | Leave the host out of the dashboard without deleting its profile. |
| `default_session` |  |  |
| `executable` |  | Remote program, if it is not found as the default name on the remote `PATH`. |
| `remote_home` |  | Value of the home variable for the remote bridge. |
| `start_daemon` |  | Start the remote daemon if it is not running. |
| `server_id` |  | Expected daemon identity, recorded on first use. |
| `connect_timeout_secs` |  |  |
| `host` |  |  |
| `user` |  |  |
| `port` |  |  |
| `identity_file` |  |  |
| `jump_host` |  |  |
| `platform` |  | `posix` (default) or `windows`: how the remote login shell parses commands. |
| `forward_agent` |  |  |
| `context` |  |  |
| `kubeconfig` |  |  |
| `namespace` |  |  |
| `pod` |  |  |
| `selector` |  | Label selector that must match exactly one running pod. |
| `container` |  |  |
| `command` |  |  |

## [dashboard]

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` |  |
| `default_view` | `"overview"` | `overview`, `hosts`, `sessions`, `tasks`, `monitors`, `incidents`, `approvals`, `events`, `resources` or `agents`. |
| `startup_dashboard` | `false` | Open the dashboard when the program is started without a command. |
| `auto_connect` | `true` |  |
| `remember_layout` | `true` |  |
| `remember_selection` | `true` |  |
| `show_local` | `true` |  |
| `show_offline_hosts` | `true` |  |
| `refresh_interval_seconds` | `5` | Interval of resource figures and consistency checks. Everything else arrives as events. |
| `max_connecting` | `6` | Hosts connecting at the same time. |
| `ascii` | `false` | Use only ASCII symbols and borders. |
| `local_environment` | `"local"` | Kind of environment the local host is; see `remotes.*.environment`. |
| `groups` | `[]` |  |
| `keys` | `{}` | Action name to keys, e.g. `quit = ["q", "ctrl+q"]`. |

