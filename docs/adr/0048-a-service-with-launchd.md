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
- Every change begins with removing the job: one `bootout`, then waiting until
  `print` no longer finds it, however long the daemon needs up to a limit. So
  each step can be repeated, and installing again is an upgrade.
- Starting is complete when one process has lived for a second. If it ends
  instead, the job is removed, since launchd would try it forever, and the error
  has the last line of its log.
- launchd starts `healix service run`, which reads `environment` as systemd does
  and becomes `healix daemon run` in the same process. The property list, which
  everybody can read, has only paths and names. A file that is there but cannot
  be read is an error, not a daemon without its keys.
- Root without `--system` is refused, as it would write into the home directory
  of whoever called `sudo`.
- On every Unix, a service of the machine needs a program that only root can
  change, with all directories above it and links resolved. Otherwise whoever can
  write there becomes root, or the account of the service.
- On every system, installing again keeps the directory and the account that are
  registered. Installing and starting are refused while a daemon that the
  service does not run has the directory.
- Without `--account` the unit for systemd names root, since systemd sets `HOME`
  only for an account that is named.
- Who runs a daemon is decided by its process number, not by whether a service is
  registered. `install.sh`, `healix update --restart` and `healix daemon restart`
  give it back to that one. A service with another directory has the same program:
  `install.sh` restarts it too, `healix update` says how to.
  With `--system`, `install.sh` deals with the service alone, because `sudo` may
  lead it to the daemon of whoever called it.
- `ProcessType` is `Interactive`: otherwise launchd slows down builds that the
  agent runs.

## Not chosen

- `SMAppService`: needs a signed application bundle.
- `KeepAlive` true and `launchctl kill`: it would come back after every stop.
- An option to register a program anyway that others can change: it would end up
  in instructions.
- Copying `PATH` from the terminal into the property list: it would be out of date
  without anybody noticing, and could hold anything.

## Consequences

`print` is made for people and Apple does not promise its form. Only three
values are read from it; if they change, status and starting report it, while
the daemon itself is not affected. launchd has no counterpart of systemd's
watchdog; the daemon ends itself when it notices that its loop has stalled, but
not if it hangs completely. After a crash it never gives up restarting: it waits
ten seconds between two starts, and HEALIX goes into safe mode after some.

A program from npm cannot be a service of the machine, only of the user. ACLs
are not looked at.

Whether an agent of a background session comes back after a restart of the Mac
before anybody logs in is not known to us, so the documentation recommends
`--system` for servers.
