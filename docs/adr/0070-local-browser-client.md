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

Approving, accepting a plan and choosing an offered answer become possible
500 ms after the request was drawn, as in the terminal. A click before
that was meant for what stood there before. Drawing the same request
again does not start the time again; a tab that was in the background does.
Refusing is possible at once. Arguments, reasons, diffs, plans and
questions show characters that nobody sees, or that change the direction of
text, as `\u{…}`. The set is that of the terminal, and a test compares the two.
More than 100 columns of blanks or five empty lines are replaced by their number. A diff is
cut after 5,000 parts and says how many lines are missing. Such a request
can be refused but not approved in the browser. What somebody types for a request stays
while others arrive and never moves to another request.

Keep the latest 12,000 presentation records in memory. Mount the most recent
140 rows by default, let a reader expand older rows and coalesce updates at
animation frames. A reconnect uses the server's bounded recent history.
The login is a cookie and a key in sessionStorage; see
[the transport](0069-browser-transport.md#authentication) for the reason. The key survives a
reload and is removed when a person signs out or the server refuses it. A new tab has the
cookie but not the key and asks for a code. As there is one cookie for all tabs, signing in there ends
the login of the tab before at its next reload or reconnection. By default the key
is the only value written to browser storage. [ADR 108](0108-browser-layout-and-replay.md)
permits an opt-in layout with opaque IDs and geometry in the same tab.
Never persist conversations, approvals, images or drafts in browser storage.

## Verification

Use Node 24 with Playwright and Chromium for the developer-only check.
Run `node scripts/web-browser.cjs PATH_TO_HEALIX CAPTURE_DIRECTORY`.
The test creates a temporary home and a mock provider, uses the executable
over both terminal and browser connections and measures a 10,000-event burst.
Set CHROMIUM for a Chromium other than that of Playwright. It also takes the
cookie on another port, as a development server could, and clicks twice.
CI does not run it. A Rust test looks for ways to make markup or code of text in the scripts. To update the generated wire
declarations, build the SDK and copy sdk/dist/proto.d.ts to web/proto.d.ts.
Check the transport with `tsc --allowJs --checkJs --target es2022 --module es2022 --noEmit web/wire.js`.

## Scope

This version presents one daemon. Multi-host navigation remains in the
terminal dashboard. A reload loses unsent drafts and, by default, local display choices.

## Several sessions in a page

Keep the single login and connection. Use a tab per attached session. Two
visible panes are views of those same tabs. Each owns its draft, stream,
sequence, pending decisions and subscription. Reject events from any other
subscription, including previous connections. Closing a tab unsubscribes
and detaches. Switching tabs retains control until release or disconnection.
On reconnect, restore observers as observers and never force a takeover.
Losing authentication clears all tabs. Redisplaying a decision restarts its
guard interval.

Limit a page to eight sessions, sharing the presentation budget across them.
Render only the visible panes. A resize can hide the second pane without
changing attachments. Keep drafts in page memory only. Multiple browser
windows would need separate authentication and could invalidate each
other's login.

The composer uses the server's existing file lookup and custom command
expansion. Display names and expanded content as untrusted text. A selection
can edit the draft but cannot submit it. Sending a custom command requires
review of the expanded prompt. Only the owning server evaluates file access,
control and policy. No new API, storage or browser credentials are needed.
