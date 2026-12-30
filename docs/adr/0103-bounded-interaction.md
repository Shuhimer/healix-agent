# 103. Keep interactive work bounded across pauses and repeated requests

Preserve previous prompt prefixes. Only new conversations receive updated
guidance about independent calls. Coalesce concurrent title requests within
a session and keep actual transport attempts distinct from logical model
calls. Do not remove unattended verification. For workspace ownership keep
both observations, but avoid inspecting the same repository twice within
one observation. Do not share observations between requests.

OpenRouter session affinity is opt-in. Only an exact official compatible
endpoint receives a temporary random identifier. Respect explicit routing,
bound the number of aliases and disable redirects while sending them. No
cross-restart identifier, project paths, session names or automatic paid
checks are needed. See [measurements](../development/interactive-workload.md).

Terminal code hints use a bounded lexical pass on complete lines, without
new parser dependencies. Keep diffs separate and skip long lines. Do not
use syntax colors in approval decisions. A foreground Unix job can give
the terminal back to its parent shell only after restoring input, revoking
temporary approval and stopping its key reader. Stop only this daemon
client, never the server. Let existing session feeds resume, refresh live
work and avoid replay of requests. Defer standalone suspension because
it would stop supervision and deadline enforcement too.

Disable affinity and remove its configuration before downgrading.
A terminal rollback need not rewrite transcripts or switch providers.
