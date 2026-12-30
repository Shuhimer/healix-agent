# 98. Choose reasoning effort at a session or task boundary

A new session may request low, medium, high or xhigh reasoning. A change
applies to subsequent turns. One task may override that choice, just as
it can override a model. An explicit override must not join another
turn. Never edit the prompt, tool definitions or previous messages to
influence reasoning. A server that advertises `session.effort` can accept
the new fields. Only the controller may change another active client's
selection. The browser also checks the settings snapshot from ADR 96.
Model selection, authority and spending limits are still independent.

Keep the session override in the existing key-value store under
`session.effort.<session id>`. Older builds reject unfamiliar fields in a
stored session preset and can replace that whole preset with defaults,
including its tool restrictions. Exclude effort from the serialized
preset. Read the preference with an indexed lookup in the same statement.
Commit preference changes with session changes. Forking copies the
preference and deleting a session removes it. Task overrides live in
the existing task JSON. No new schema is needed.

The provider applies [ADR 97](0097-provider-effort.md) to the selected
model for each request. A session preference can be dormant while an
unsupported model is selected. Returning to default removes the session
override. A provider's refusal does not silently change future requests.
