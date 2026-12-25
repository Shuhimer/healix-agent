# For maintainers

What only people with rights to the repository on GitHub and to the npm packages do.
Making a release is in [RELEASE.md](../../RELEASE.md).

## A new developer

1. Settings → Collaborators → Add people. *Write* is enough to push branches, review
   and merge.
2. Point them to [CONTRIBUTING.md](../../CONTRIBUTING.md).

Rights on npm are not needed: the workflow publishes. Who may write can start the workflow "Release"
and publish a draft, which cannot be undone. Agree on who does that.

## Protecting main

Documents only ask; GitHub enforces. Settings → Rules → Rulesets → New branch ruleset, for the
default branch:

- Restrict deletions, and block force pushes.
- Require a pull request before merging, with 1 approval. Dismiss approvals when new
  commits are pushed. Allow squash as the only way to merge.
- Require these status checks: `lint`, `test (ubuntu-24.04)`, `test (ubuntu-24.04-arm)`,
  `test (windows-2025)`, `test (windows-11-arm)`, `dashboard-scale`, `Real SSH and Kubernetes`,
  `package / linux-x86_64`, `package / linux-aarch64`, `package / windows-x86_64`,
  `package / windows-aarch64`.

Leave out the three jobs for macOS, because there is not always a machine, and `audit`, which
can fail because of a report about a library on any day. Look at them by eye.

GitHub does not let people approve their own pull request, nor those that an agent opened with
their account. **As long as there is only one person**, turn the rule on without the approval, or allow
the administrator to bypass it.

## Other settings

- Settings → General: "Automatically delete head branches".
- Settings → Advanced Security → "Private vulnerability reporting": on.
  [SECURITY.md](../../SECURITY.md#reporting) sends people there.
- Settings → Environments → `npm`: required reviewers, if a second person is to
  confirm that a release goes to npm.
