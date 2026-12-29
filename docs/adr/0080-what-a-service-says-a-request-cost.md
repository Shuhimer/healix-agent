# 0080. What a service says that a request cost

Status: accepted. Updates [ADR 64](0064-rules-and-usage.md).

## Situation

ADR 64 estimates costs from prices that a person enters. Without them `healix usage` says only that there is no price.
Some services name the amount themselves. OpenRouter sends in the usage of every answer, streamed or not:

```json
{"prompt_tokens": 32, "completion_tokens": 32, "cost": 6.72e-06, "is_byok": false, "cost_details": {"upstream_inference_cost": 6.72e-06}}
```

Its [documentation](https://openrouter.ai/docs/cookbook/administration/usage-accounting) calls `cost` "the total amount
charged to your account", in credits. [One credit is one US dollar](https://openrouter.ai/docs/api_reference/limits), and the base
currency of credits [is US dollars](https://openrouter.ai/docs/faq). Read on 2026-12-28.

Nothing in an answer names the currency. A field `cost` of another compatible server can be in euros, in points, or an estimate.

## Decision

**Who is believed.** `cost` counts as US dollars from `https://openrouter.ai` and the hosts below it, such as `eu.openrouter.ai`. For
others, such as a proxy in front of it, a person sets `reports_cost_usd` of the provider to `true`; `false` turns it off. The
address of the settings decides, never the answer. This is for Chat Completions and the Responses API, where the field is documented. The
Messages API of OpenRouter does not document it, so it is not read there.

**What is believed.** A number from 0 to 1000 dollars. Anything else (negative, text, larger) is treated as if nothing had been said, and the
answer is used as always. `NaN`, `Infinity` and numbers too large for JSON are cut out of the message before it is parsed again, as they would
otherwise fail the whole answer. Zero is an amount: a free model costs 0 and is not "no price".

**A key of one's own at the maker of the model** (`is_byok`). Then `cost` is only the fee of OpenRouter, often 0, and the maker sends a
bill of its own. The documentation calls `upstream_inference_cost`
[an estimate](https://openrouter.ai/docs/guides/features/broadcast/otel-collector) and its own example marks the sum of both as one. So
neither counts as reported. Entered prices apply, or there is no price.

**One kind per request.** What the service said wins. Such a request is left out of the counts that an estimate is made from, so it cannot be
in both. The reported part never changes with the prices; the estimated part is still calculated when it is read.

**Whole numbers.** Migration 016 adds to a daily row the number of requests with an amount and their sum in picodollars (10⁻¹² of a
dollar). Requests cost about 10⁻⁷ dollars and more, so rounding does not matter, and a sum does not drift. 64 bits hold nine million
dollars for a day, model and session; reading sums does not fail beyond that. Older rows stay as they are: nobody noted an amount.

**Both kinds stay visible.** `amounts` on the wire is the sum, as before. New are `reported`, the number of requests with an amount, and
`estimated`, the part of `amounts` that was calculated. The column is called "Cost". An estimate is marked, and a sum of both names
its estimated part. The program of the status line gets the sum in `cost.total_cost_usd`, as before only if no request is missing, and the estimated part
in `healix.estimated_cost_usd`. Very small amounts get more decimals, so that nothing looks free that is not.
`healix usage` never cuts an amount: without room for the column it stands below the table.

**Every request that was charged for:**

| Request | |
| --- | --- |
| Answer of a session, a subagent, a summary, a title | counted once, with the model that answered |
| Attempt that failed after the service named its price, then repeated or taken over by another model | each counted as a request of the model that was asked, also if no model answers in the end |
| Attempt that failed without an amount | not counted, as before; there is nothing to go by |
| Stopped before the amount came, which is the last thing in a stream | not counted. OpenRouter ends the charge at once only for [some makers](https://openrouter.ai/docs/api_reference/streaming) |
| Stopped after it came | counted, although the answer is dropped |
| Answer without usage | named as incomplete usage, as before |
| Text of a report by a model | counted in `healix usage` from now on, under no session |
| Trial request of the setup (`healix init`, `/login`) | not counted: there may be no database yet |

**Recorded as soon as it is known.** An attempt that failed is written at once, on the day on which it was priced, by a piece of work of its own
and not after all repetitions. A title and a report have a time limit, and a session that another process takes over is dropped; what
was priced until then is recorded all the same. The same work goes on when a person stops a turn while the database is busy.

**A record that fails changes no result.** For attempts that failed, summaries, titles and reports it is only logged, with the
amount. The answer of a turn is as before: it waits for a busy database and fails with it, because the budget of the session rests on it.

**Paid attempts use up `token_budget`.** Tokens of an attempt that failed but was priced count towards the budget of the session. It is
there to limit what is spent, and these were. Attempts without an amount do not count, as before.

## Not chosen

Asking OpenRouter afterwards (`/api/v1/generation`): another request per answer, and only for one service. It would also find what a stopped
request cost.

Prices from the list of a service: these are estimates again, and prices change.

A currency as a setting: no other service with a documented currency is known here. It can be added beside `reports_cost_usd`.

Dollars as floating point in the database: sums would depend on the order.

## Consequences

The sum is what services said about requests that were recorded. It is not the bill: stopped requests, fees for buying credit and other programs
with the same key are missing.

What is still lost: the attempt in flight when its caller gives up or is dropped, as its stream has not ended; an answer of a turn that waits for
a busy database while its session is taken over; what waits for a busy database longer than 40 seconds or when the program ends.

A program before 0.1.7 with a newer daemon shows the right sum under its title "Estimated cost". A newer program with an older daemon
marks everything as an estimate, which it is.

A database with schema 16 is not opened by 0.1.6. The copy from before the upgrade is beside it, as with every migration. 0.1.6 also refuses
settings with `reports_cost_usd`.
