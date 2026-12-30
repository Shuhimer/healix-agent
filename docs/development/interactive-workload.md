# Measuring requests and workspace scans

Run these checks in a temporary home, with a local build. Neither one calls an external model. Use the same build profile, host and filesystem when comparing versions.

## Request schedule

```sh
cargo build --locked -p healix
python3 scripts/request-cost.py target/debug/healix
```

The loopback Chat Completions service drives four variants of each case. It alternates the two schedules and checks the tool results, final files, final answer, system and tools prefix, and end-of-work check. Each schedule gets the same prompts, tools and initial files. The fixture executes no commands in the agent. The repair case compares two files, fixes a failing content assertion, then reads the result separately. No usage or price is supplied, so token, cache and cost totals are unknown.

| Case | Individual sends | Grouped sends |
| --- | ---: | ---: |
| Answer | 4 | 4 |
| Independent search | 12 | 8 |
| Two edits and verification | 20 | 16 |
| Failing check, repair and verification | 20 | 16 |
| Unattended work with step updates | 28 | 20 |
| Total | 84 | 64 |

On the same unoptimized Linux binary, all 20 cases passed each way, including four end checks each. Elapsed time p50/p95 including CLI startup was 334/642 ms for individual sends and 324/977 ms for grouped sends. Grouping did not improve p95 on this busy host.

These are two scripted *schedules*. A model may ignore the guidance. The same executable supports both schedules. Do not interpret the 24% difference as a measured improvement between versions or a prediction of provider latency. The service excludes automatic titling from both runs. The concurrent title test separately checks for a single charge when two refreshes overlap.

Count logical requests with the `model request` debug event. Classify them by category (primary, task_only, verification, title, summary or report). The child flag distinguishes a child turn from its parent's. Count HTTP send attempts with `model HTTP attempt`, including retries and effort downgrades. A `model reroute` event indicates a reason, not an extra request. These events carry no prompt or output. A transport attempt may fail before reaching the service. A local server's received count is definitive for the fixture.

## File observations

```sh
cargo run --locked -p healix-agent --example workspace_scan -- 30
```

Each round uses a fresh tree of empty files in groups of 100, an untracked file, a repository marker and a linked worktree marker. Measure both observations around a no-op, then repeat on the same tree. The first pass is cold for the application, but creating a tree populates filesystem caches. No system-wide cache flush is performed. Above 10,000 names the agent still gives up on attributing new files, so 50,000 is a limit test.

### Local Linux comparison

Using the same example against the b07458c scanner and its revision, on tmpfs with unoptimized binaries, alternating the order of the executables each round. Each cell combines two runs of 30 samples, one with the benchmark on a single CPU. The host was also compiling and running tests. Times in milliseconds cover the pair of observations, excluding fixture creation.

| Files | Pass | Before p50 | After p50 | Before p95 | After p95 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1,000 | First | 9.33 | 5.45 | 46.87 | 27.95 |
| 1,000 | Repeat | 9.11 | 5.43 | 33.51 | 31.55 |
| 9,000 | First | 109.90 | 76.34 | 241.18 | 145.00 |
| 9,000 | Repeat | 87.46 | 58.98 | 237.73 | 142.03 |
| 50,000 | First | 44.48 | 41.07 | 118.22 | 99.66 |
| 50,000 | Repeat | 39.94 | 44.88 | 117.70 | 129.33 |

For 9,000 files median elapsed time was about 31% lower on first observation and 33% lower on repeat. The 50,000-file repeat was slower in the combined data. Individual runs varied substantially. These are local measurements, not release-build targets. The original root-only unit fixture observed the same Git directory twice per snapshot. The updated test includes a linked worktree and requires exactly one visit per snapshot, including a new visit after the command. The agent still checks path identity on deletion. No state carries over between commands.

## Testing provider affinity separately

[OpenRouter documents](https://openrouter.ai/docs/guides/best-practices/prompt-caching#using-session_id-for-sticky-sessions) automatic prompt caching on DeepSeek, default sticky routing and the optional `x-session-id`. There is no requirement to send an ID. Routing cannot guarantee a hit. A manual provider order may override stickiness. The exact endpoint, availability and prices must be checked before any paid experiment.

The optional provider setting `openrouter_session_affinity` defaults to false. It applies only to Chat Completions at `https://openrouter.ai/api/v1` with kind `openai_compatible`. An explicit `x-session-id`, `session_id` or `prompt_cache_key` takes precedence. Do not set a literal session header as well. With affinity active the client does not follow redirects. The adapter holds up to 512 random session aliases in memory. Replacing the adapter, restarting the process or evicting a key discards the association. Older clients may reject the new key. Remove it from shared settings before downgrading.

For a separately authorized live comparison, alternate on and off using fixed prompts, model, provider and effort. Measure reported cached reads divided by input tokens, actual billed USD, first-token and total latency, and errors. Treat missing or ambiguous usage as unknown. Keep the setting opt-in unless the extra benefit can be reproduced.
