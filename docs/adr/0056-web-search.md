# 0056. Searching the web

Status: accepted

## Situation

The agent could read a page whose address it knew, but not find one. Every search service
wants an account, or a server of one's own. The query leaves the machine, and the results
are written by strangers.

## Decision

**A service that the person has chosen**, in `healix.search`: a SearXNG server, Brave
Search or Tavily. Without it the tool `web_search` does not exist. So it costs no tokens,
and the beginning of a request is what it was ([ADR 45](0045-requests-that-a-cache-can-reuse.md)).
With it, only its name is in the instructions until the model loads it, as with `web_fetch`.
It returns title, address and an excerpt. To read a page the agent uses `web_fetch`, whose
rules then count for that page.

**The risk is R1, like a GET request.** The query leaves the machine and changes nothing.
The model could always write a query into an address and fetch that from any host with R1;
here it can only choose the words, not the host. That Tavily takes the query with POST does
not change what happens. So it also runs read-only and while planning. Who does not want
that takes a rule: `WebSearch` in `ask` or `deny` works as in Claude Code.

**The rules know the service as a host.** `WebSearch(domain:…)` means the host of the
service, not of the results. A `deny` rule for `WebFetch` that covers this host, or every
host, also forbids the search. Claude Code has no other pattern for `WebSearch`; one that
stands there all the same restricts every search, because nobody can say what it leaves out.

**The checks are those of `web_fetch`**, in the same function: `allow_hosts`, private and
link-local addresses, rules, and connecting to the address that was checked. Redirects are
stricter. They are followed only within the same scheme, host and port, because key and query
were meant for that one. Where another one would lead is said, without its path.

**The key** goes into a header of the request to that origin, marked so that no library
prints it. It is looked up at each search, after the rules, so a new one behind `file:` or
`command:` works at once; one from `env:` or in the settings itself needs a restart of the daemon.
Nothing of what a service writes in a refusal is passed on, only the status and what to do. If
a result repeats the key, it is taken out, even if it is too short for the general redaction.

**Limits.** At most 20 results, 400 characters for a query with its domains, 200 for a title,
600 for an excerpt, 20,000 bytes for all, 4 MiB for the answer and 30 seconds for each request.
Domains have to be names, so that they carry no operators into the query. Because not every
engine behind SearXNG knows `site:`, results of other domains are left out here as well.

## What the services say

Read on 2026-12-25 through Context7 and a web search. Nothing was sent to them.

| | Request | Source |
| --- | --- | --- |
| SearXNG | `GET /search?q=…&format=json`; `results[].title,url,content`, `unresponsive_engines`; 403 if `search.formats` lacks `json` | `docs/dev/search_api.rst`, `searx/webutils.py` and `searx/result_types/_base.py` in github.com/searxng/searxng |
| Brave | `GET https://api.search.brave.com/res/v1/web/search`, `X-Subscription-Token`, `count` up to 20, `site:` and `OR`; `web.results[].title,url,description` | api-dashboard.search.brave.com/documentation/services/web-search and /resources/search-operators; 400 characters and 50 words from a search result about api.search.brave.com/app/documentation/web-search/query |
| Tavily | `POST https://api.tavily.com/search`, `Authorization: Bearer`, `query`, `max_results` up to 20, `include_domains`; `results[].title,url,content`; 429, 432, 433 for limits | docs.tavily.com/documentation/api-reference/endpoint/search |

## Not chosen

- The search that a model service brings along: it works with one provider only, and no
  rule here sees what it does.
- Reading the result page of a search engine without its interface: most forbid it, and it
  breaks with every change of the page.
- A tool that is always there and says that nothing is configured: every request would pay for it.
- Several services, or a second one when the first fails: no need so far.

## Consequences

- Whoever runs the service reads the queries. SearXNG passes them on to other engines.
- A page can ask the agent to search for something that it has read elsewhere, and so send
  it to the service. It could already do so with an address. `ask` for `WebSearch` and
  `WebFetch`, or `allow_hosts`, prevents it.
- With `allow_hosts` the host of the service has to be in it, and with
  `allow_private_hosts` off no server on the own network can be used.
- Settings are read at the start, so the daemon has to be restarted after a change.
- `doctor --online` spends one search.
