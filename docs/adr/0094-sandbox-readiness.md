# 94. Check both local support and the workspace sandbox

The ordinary doctor reports the sandbox chosen for commands in the current
directory. When it is off, that tells someone preparing a new host nothing
about what would happen if they enabled it. A supported host can also have
an unprotected workspace.

## Decision

`doctor --for sandbox` calls the platform probe from [ADR 58](0058-a-sandbox-of-the-operating-system.md)
even if the setting is off. It reports that result separately from the
policy engine's effective sandbox. Only a working probe and an active
sandbox meet this requirement. An explicit user preference to run without
one on unsupported hosts stays in effect for normal work and fails this
readiness check. Missing signal or device controls on older Linux kernels
remain warnings. Use the two capability flags for stricter deployment rules.

Ordinary doctor does not start an extra process for a disabled sandbox.
On macOS the explicit probe tries an allowed exit and a forbidden write.
Give that write a fresh private directory, pass the path as a separate
argument and check the expected failure code. A malformed shell command
must never be mistaken for proof that isolation works.

The result describes a single local process and directory at check time.
It grants no permission and makes no claim about an already running daemon
or a remote session. Enforcement still runs when commands start. Keep the
current refusal behavior, configuration and wire protocol.

## Alternatives and conditions for revisiting

- **Linux.** Probe enforced restrictions. A kernel version alone does not
  establish the enabled [Landlock ABI](https://docs.kernel.org/userspace-api/landlock.html).
  [Bubblewrap](https://github.com/containers/bubblewrap#sandbox-security) needs
  a reviewed set of namespaces, mounts and filters. A host can also deny
  user namespaces. Finding a binary cannot verify any of those properties.
- **Native Windows.** [AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation)
  deserves a separate prototype with a dedicated identity and explicit grants
  to a disposable workspace. It would need native tests for inherited handles,
  reparse points, child processes, terminal access, credential stores and
  cleanup after crashes. Changing the user's source tree ACLs to enable
  commands is out of scope. Job control alone cannot enforce file policy.
- **External environments.** [Windows Sandbox](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file)
  enables networking by default, and mapped folders expose host files.
  A separately managed VM can contain the entire agent. Run doctor inside
  the guest and review its mounts and networking independently. No external
  environment counts as evidence of per-command isolation in the host.

A future backend must pass the native refusal, child, file, network and
recovery tests of ADR 58. Require explicit selection from a trusted source
and refuse unsupported limits. Do not discover or run a helper from a
project or automatically switch to a different backend.
