# 0032. Three kinds of model provider

Status: accepted

## Situation

"OpenAI-compatible" and OpenAI are no longer the same. OpenAI's current models
call tools only through the Responses API, while other servers offer Chat
Completions. Claude has its own API. It rejects thinking that is returned out
of place or after its instructions, tools or earlier messages have changed.

## Decision

`openai_compatible` speaks Chat Completions, `openai` the Responses API and
`anthropic` the Messages API. Setup has no default among them and guesses no
model name.

Reasoning is stored with its place in the answer. Claude's is returned only if
a fingerprint of everything before it is unchanged; otherwise it is left out
and text and calls remain. OpenAI does not store the conversation
(`store: false`).

## Consequences

Loading a tool or compacting costs Claude the thinking from before. A server
that merely resembles OpenAI needs `openai_compatible`, even behind a proxy.
