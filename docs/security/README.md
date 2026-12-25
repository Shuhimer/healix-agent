# Security

The model, risk classes, limits and how to report problems are in
[SECURITY.md](../../SECURITY.md).

## A careful daemon

- `"sandbox": {"enabled": true}` on Linux and macOS
  ([what it does](../user-guide/configuration.md#sandbox)); `healix doctor` says whether it works.
- Its own account, not root or an administrator:
  `healix service install --system --account healix`, with a program that only
  root can replace ([installation](../installation/README.md#as-a-service)).
- `"daemon_profile": "supervised"` in `healix.policy`, or `read_only` if it only watches.
- `"restrict_reads": true` and `allow_hosts` for the services it needs.
- Remediation through small programs with `sudo` rules for exactly those,
  written as `healix.remediation.actions`.
- `deny` rules for what it must not see, and `DISABLE_AUTOUPDATER=1` if you
  decide yourself when to update.
- Keys as `file:` references, mode 600, one key per daemon so that it can be revoked.
- `healix data backup` and an export of the audit log kept elsewhere.
