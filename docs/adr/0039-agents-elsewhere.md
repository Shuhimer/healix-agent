# 0039. Agents elsewhere through A2A

Status: accepted

## Situation

Agent2Agent is the common protocol for giving work to agents of others. Version
1.0 changed names and forms of 0.3, and both are in use.

## Decision

HEALIX is a client. It speaks 1.0 and 0.3 over JSON-RPC, the binding most
agents offer, with its own small implementation: the needed part is four
requests, and the checks for addresses apply to it as to every other request.

- Only the operator registers agents. The card is fetched at each use and may
  not direct messages to another origin, since they carry a token.
- A message is a change with the risk the operator gave the agent, R3 if none.
  Looking at a task is R1.
- A message is sent once. If no answer comes, whether it arrived is unknown and
  is said so.
- It does not wait for the end within one request but asks again, so that a
  lost connection does not lose the task.
- Answers are data from outside.

## Consequences

Agents that only offer gRPC or plain HTTP are refused with that reason.
Streaming and push notifications are not used. HEALIX does not offer itself as
an agent: that would open a port, which nothing does today.
