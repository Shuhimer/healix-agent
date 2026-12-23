# 0048. A service with launchd

Status: accepted

## Situation

On Linux and Windows the service manager starts the daemon and restarts it after
a crash. On macOS there was only `healix daemon start`. launchd differs from
systemd in some points that matter:

- An account has two domains. `gui/UID` exists while it is logged in at the
  desktop, `user/UID` also over SSH. The second takes only agents that are
  limited to background sessions.
- There is no reliable way to stop a job that stays registered: a signal reaches
  only a process that runs at that moment, not one that is about to be restarted.
- `bootout` can return before the job is gone, and `bootstrap` then fails with
  "Input/output error".
- There is no file for variables, and no sign that a program is ready.
- `sudo` keeps `HOME`.

## Decision

- A LaunchAgent for the user, a LaunchDaemon with `--system`, both with
  `bootstrap`, `bootout`, `enable`, `kickstart` and `print`; none of the old
  verbs such as `load`.
- The domain is `gui/UID` if `print` finds it, otherwise `user/UID`. The property
  list is adapted to that at each start. It never names both kinds of session,
  since then the agent would run twice after a login at the desktop.
- `KeepAlive` with `SuccessfulExit` false: a crash is followed by a new start, an
  orderly end is not. `stop` removes the job from launchd and keeps the file, so
  that it runs again after the next login, as an enabled unit does.
- Every change begins with removing the job and waiting until `print` no longer
  finds it. So each step can be repeated, and installing again is an upgrade.
  Starting is complete when one process has lived for a second. If it ends
  instead, the error has the last line of its log.
- launchd starts `healix service run`, which reads `environment` as systemd does
  and becomes `healix daemon run` in the same process. The property list, which
  everybody can read, has only paths and names.
- Root without `--system` is refused, as it would write into the home directory
  of whoever called `sudo`.
- `ProcessType` is `Interactive`: otherwise launchd slows down builds that the
  agent runs.

## Not chosen

- `SMAppService`: needs a signed application bundle.
- `KeepAlive` true and `launchctl kill`: it would come back after every stop.
- Copying `PATH` from the terminal into the property list: it would be out of date
  without anybody noticing, and could hold anything.

## Consequences

`print` is made for people and Apple does not promise its form. Only three
values are read from it; if they change, status and starting report it, while
the daemon itself is not affected. launchd has no counterpart of systemd's
watchdog; the daemon ends itself when it notices that its loop has stalled, but
not if it hangs completely. It also never gives up restarting: it waits ten
seconds between two starts, and HEALIX goes into safe mode after some.

Whether an agent of a background session comes back after a restart of the Mac
before anybody logs in is not known to us, so the documentation recommends
`--system` for servers.
