# Security

The model, risk classes, limits and how to report problems are in
[SECURITY.md](../../SECURITY.md).

## A careful daemon

- Its own account, not root or an administrator:
  `healix service install --system --account healix`.
- `policy.daemon_profile = "supervised"`, or `read_only` if it only watches.
- `policy.restrict_reads = true` and `allow_hosts` for the services it needs.
- Remediation through small programs with `sudo` rules for exactly those,
  written as `[[remediation.actions]]`.
- Keys as `file:` references, mode 600, one key per daemon so that it can be revoked.
- `healix data backup` and an export of the audit log kept elsewhere.
