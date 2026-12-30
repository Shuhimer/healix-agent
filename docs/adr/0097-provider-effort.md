# 97. Lower reasoning effort only after a value rejection

## Decision

Use `medium` for a recognized reasoning model unless the operator selected a
level. An explicit session choice wins over the provider's `extra_body`, then
the top-level `effortLevel`. The wire formats differ.

| API | Field |
| --- | --- |
| [OpenAI Responses](https://developers.openai.com/api/docs/guides/reasoning) | `reasoning.effort` |
| [Chat Completions](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create) | `reasoning_effort` |
| [Anthropic Messages](https://platform.claude.com/docs/en/build-with-claude/effort) | `output_config.effort` |

A provider kind alone does not establish support. Recognize named models
and dated snapshots. An operator can opt in a compatible endpoint with
`supports_effort` or an explicit provider effort field. Set the flag to
`false` for a proxy that rejects it. The inherited preference alone cannot
opt in an unknown model. Leave unrelated nested fields intact.

Only an HTTP 400 or 422 identifying a rejected value of the correct field
allows a lower level. Check the structured error before rendering it for
people. Some services provide only a validation message. Accept a narrow
set of value-specific forms and preserve ambiguous failures. Rejecting
the parameter itself is different. Omitting it on retry could increase
effort at a service with a high default.

Try `xhigh`, `high`, `medium`, `low` in descending order, starting at the
requested level. A pre-existing `max` preference can step down to `xhigh`.
Retain the original request deadline and cancellation token. Only the
effort field changes. Announce the lower level without forwarding service
text and do not persist a downgrade. This adds no retry after output
starts or on an authentication, rate, network or timeout error. Existing
router retry and fallback policies remain independent.

## Consequences

Unknown models need an explicit opt-in. A provider can reject a level
again on a later request. This avoids stale cross-session preferences
after a service update. A service can charge for rejected requests.
Tests use local HTTP fixtures. No live access or paid request is required.
