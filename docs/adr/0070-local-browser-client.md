# 0070. One session server per browser

Status: proposed

## Decision

Compile the HTML, CSS, JavaScript, icon and translations into the executable.
Serve only exact asset names through [the web transport](0069-browser-transport.md).
Users and Rust builds need no JavaScript toolchain. The browser imports no
third-party code. It selects English or Korean from the installed locales.
It renders model text, file names, arguments, tool output and patches with
text nodes. No HTML parser, link activation, image preview or external font
is involved.

Use the session protocol, the SDK's generated declarations and one connection
to the local server. Use an attach snapshot followed by a subscription from
its sequence. After a lost connection show the last state and disable input
and decisions. Reattach only to the same server. Never resend a prompt or
answer. A new connection gets a new identity. If another client owns the
session, leave control with it until an explicit takeover. The server decides
permissions. No client grants itself a higher role. A dangerous or unknown
risk also requires typing the host name.

Keep the latest 12,000 presentation records in memory. Mount the most recent
140 rows by default, let a reader expand older rows and coalesce updates at
animation frames. A reconnect uses the server's bounded recent history.
Cookies are the only persistent authentication mechanism. No conversation
or application state is written to browser storage.

## Verification

Use Node 24 with Playwright and Chromium for the developer-only check.
Run `node scripts/web-browser.cjs PATH_TO_HEALIX CAPTURE_DIRECTORY`.
The test creates a temporary home and a mock provider, uses the executable
over both terminal and browser connections and measures a 10,000-event burst.
Set CHROMIUM for a nonstandard Chromium path. To update the generated wire
declarations, build the SDK and copy sdk/dist/proto.d.ts to web/proto.d.ts.
Check the transport with `tsc --allowJs --checkJs --target es2022 --module es2022 --noEmit web/wire.js`.

## Scope

This version presents one daemon. Multi-host navigation remains in the
terminal dashboard. A reload loses unsent drafts and local display choices.
