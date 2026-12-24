# 0045. Requests that a cache can reuse

Status: accepted

## Situation

Services for language models keep the state of what they have read (the KV
cache) and reuse it for a request that begins with the same tokens. That is
faster and cheaper, for a long conversation by far. It ends at the first
token that differs, and tools and instructions stand before all messages.

HEALIX wrote date, permission mode, language, tools not yet loaded, skills and
`AGENTS.md` into the instructions anew at every step, put loaded tools into the
middle of the list, and sent no tools at a limit. Each such change made the
service read everything again. For Claude only the instructions were marked for
the cache, not the conversation. Compacting sent an extract to the model as a
new request, right after the service had read the whole conversation, and what
the summary left out was lost to the model.

## Decision

A conversation only grows at its end.

- The instructions are written once and stored with the session (`frame`), so
  they also survive a restart. What changes later is told in the conversation,
  once. Files are compared at the start of a turn; mode, language and date at
  every step.
- Loaded tools stand after the others, in the order in which they were loaded.
- At a limit the tools stay and a notice says that they no longer run. Only a
  model that answers with nothing but calls is asked again without them.
- Claude gets a second mark at the end of the conversation, OpenAI a
  `prompt_cache_key` per session. Other servers get no field they may not know:
  they compare the beginning by themselves (for example vLLM, SGLang, llama.cpp).
- A branch starts with the instructions and tools of its original.

Compacting asks for the summary as the next message of the same conversation.
So only the question is new to the service, and the model has the whole text
before it. If that does not fit, or `model.tasks.summarize` names a model,
it is a request of its own as before.

Compacting cannot keep the cache of the messages, since they are what is
replaced. What it keeps:

- tools and instructions, unchanged if nothing has changed;
- the last messages (`keep_recent`), word for word;
- what the user wrote, word for word as far as a tenth of the window allows,
  beside the record from the database (objective, tasks, changes, failures);
- everything else in the database, where `conversation_search` finds it.

## Not chosen

- Compaction by the service (Claude, OpenAI): only the same service could go on
  from its result, and nobody could read or correct it.
- Removing old results of tools at every step: each time everything after them
  would have to be read again.
- Calling tools that are not loaded through one general tool: it would keep the
  cache, but models follow a schema they are given as a tool more reliably.

## Consequences

Loading a tool still costs one full reading, so the instructions ask to load all
at once. A changed `AGENTS.md` stands in the conversation a second time until it
is compacted. How much came from the cache is shown as the service reports it;
one that reports nothing shows 0.

## Added for 0.1.4

Long work was measured with a service that counts tokens and knows its window
(`crates/agent/tests/reuse.rs`). With 32,000 tokens the conversation was
shortened every six steps, and work ended with an error where the service counted
more tokens than were estimated. So:

- The estimate is corrected with what the service counted for the last request of
  the session. A smaller window than the settings say is remembered only if the
  service names it when it refuses. Without a number the refusal counts until the
  next answer: a proxy or another model may have been the reason, and a wrong
  limit would shorten the conversation again and again.
- Instructions and tools count when it is decided whether to shorten. Before, only
  the conversation did.
- After shortening, less than half of the room is taken, so that it lasts. The
  latest results stay, because the model has not seen them. Together they take a
  quarter of the room at most. If that is still too much, they are made shorter
  for the model, which is told the file with the whole text. The database keeps
  the whole result, too.
- The question for a summary goes on from the conversation also after a refusal,
  if needed without the latest messages, which stay anyway. A model that answers
  with calls, or whose summary was cut off, is asked once more in the same place.
  `/compact` asks the model of the conversation.
- Claude also gets a mark at the end of the request before, because it looks back
  from a mark over 20 blocks only.
- `{session}` in a header of a provider is the id of the session. With several
  servers behind a router, each has a cache of its own.

Each shortening still costs one reading of what is left, about half of the room.
With large results in every step it comes every two or three steps, with a window
of 16,000 tokens at every step, and a cache can serve only 50 to 60 % of the
requests. A larger window helps there, not another rule.
