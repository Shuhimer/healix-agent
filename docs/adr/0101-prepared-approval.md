# 101. Prepare a one-use approval shortcut

Use the same review in the browser and terminal. A preset selects only the
daemon-offered Cargo and npm bundles. A stricter preset also refuses remaining
questions according to ADR 83. Neither changes the default policy or makes
builds read-only. A refusal can leave work incomplete.

Only a controlling terminal in Accept edits can prepare the next Shift+Tab.
Keep its challenge in that chat in memory, for one use within the existing
120 second preview window. Never persist preferences in project settings.
The next key submits the reviewed options rather than renewing the preview.
Control, workspace, manifests, policy and sandbox checks still apply. A new
task invalidates unused previews, including those in an open browser review.
Advertise session.auto_shortcut only on daemons with that protection.
Clients without this feature can keep using the immediate review.

The 179 literal cases in the command audit retain their classifications.
Among those cases only the following exact vectors can match a selected
bundle before server checks. No blanket shell or interpreter grant exists.

| Selection | Eligible vectors in the audit | Other command vectors eligible |
| --- | ---: | ---: |
| Default files | 0 | 0 |
| Cargo check, build, test, clippy | 4 | 0 |
| npm test, npm run build | 2 | 0 |
| Both | 6 | 0 |

Disable the new client entry points to roll back. Retain the stale preview fix.
