# Contributing

[한국어](docs/development/ko/contributing.md)

For everybody who changes HEALIX, by hand or with an AI agent. The rules are the
same; what only agents need is in [AGENTS.md](AGENTS.md).

## The first day

1. Install Rust with [rustup](https://rustup.rs), git and a C compiler: `gcc` or `clang` on
   Linux, `xcode-select --install` on macOS, the MSVC build tools on Windows.
   rustup then installs the version in `rust-toolchain.toml` by itself.
2. Get it and check the tools:

   ```sh
   git clone https://github.com/Shuhimer/healix-agent
   cd healix-agent
   cargo xtask bootstrap     # lists missing tools, fetches dependencies
   cargo build -p healix     # target/debug/healix
   ```

3. [Run it without a model](docs/development/README.md#run-it-without-a-model). No key is needed.
4. Read [ARCHITECTURE.md](ARCHITECTURE.md), then the part of the
   [development guide](docs/development/README.md) that you need.

## From an idea to main

1. **Say what you take.** For more than a small fix, open an issue or assign
   yourself to one, so that nobody does the same. Agree there on what is wanted
   before a large change. Ideas are in [ROADMAP.md](ROADMAP.md).
2. **Make a branch** from the latest `main`: `feature/…`, `fix/…` or `docs/…`. Nobody pushes to
   `main` directly. Without write access, work in a fork.
3. **Change it, with a test** that fails without the change.
4. **Run `cargo xtask verify`** before you push. While you work, run
   [only what fits](TESTING.md#which-tests).
5. **Open a pull request**, as a draft while it is not finished. One subject each. The
   template asks what was tested and what was not.
6. **CI passes and one other person approves.** The approval of an AI agent does not count, and
   whoever started an agent is the author of its work and does not approve it.

   **For now one GitHub account is used**, and GitHub lets nobody approve their own pull
   request. Until there is a second one, the owner reads the pull request and merges it when CI has
   passed; the approval is left out, nothing else.
7. **Squash and merge.** The title of the pull request becomes the commit in
   `main`: say what changes, as in "Show the branch in the status line". Delete the branch.

If `main` has moved on, merge it into your branch. Do not rewrite a branch that others
have looked at.

## What belongs in a pull request

| Changed | Also |
| --- | --- |
| Something that users notice | A line under `[Unreleased]` in [CHANGELOG.md](CHANGELOG.md), and the [guide](docs/user-guide/README.md) in both languages |
| Text for people | Both files in `crates/core/locales` |
| The database | A new file in `crates/storage/src/migrations`; never one that was released |
| The protocol | [protocol.md](docs/architecture/protocol.md) |
| A decision that others will ask about | A file in `docs/adr` and a line in [DECISIONS.md](DECISIONS.md) |
| A planned piece of work | Its [task](.harness/README.md), with evidence |
| `CONTRIBUTING.md`, `ARCHITECTURE.md`, the development guide | Its Korean version in `docs/development/ko` |

`PROGRESS.md` and `.harness/state/current.json` are brought up to date with a
release, not in every pull request.

**Numbers** of migrations, decisions and tasks: take the next free one in `main`.
If somebody else merges the same number first, the later one changes its own.

**Languages.** Source comments, commit titles and titles of pull requests are English. Issues, the
text of pull requests and reviews may be Korean.

## When you review

Look for what can go wrong, not for taste; the formatter and Clippy have
decided that. Ask above all:

- Would the new test fail without the change? Was a test or a criterion weakened?
- Can text from a model, a program or another host authorize something?
- Can a secret reach a log, an event, an export or an error?
- What happens on Windows, after a crash, and with an older client or daemon?
- Does the pull request claim something that did not run?

A change to permissions, secrets, the protocol, migrations or workflows needs
somebody who knows that part.

## CI

It runs for every pull request: format, lint, all tests on Linux, macOS and
Windows, packages, SSH and Kubernetes. It takes 25 to 40 minutes, longer while
GitHub has no Mac free. Where only documents (`*.md`) and `.harness` change, just
format, lint and the check of the documents run.

- A failure is not run again until it passes. Read the log; a test that fails
  sometimes is an error in the test or in the program.
- **macOS** PRs build and install the ARM64 package on the test runner. Release
  builds still require all six packages. For an open PR from this repository,
  CI can retry a single cancelled macOS job once if no runner or step was
  recorded and everything else passed or was skipped. Check the attempt number
  before retrying by hand. If a machine is still unavailable, document it in
  the PR when merging without macOS. Investigate any test or build failure.

## Never

- Weaken or skip a test to get a green result.
- Commit keys, tokens or real data, or write them into an issue. The repository is public.
- Use a real production system for a test.
- Publish a release without the [maintainers](docs/development/maintainers.md).

Security problems are not reported in public: see [SECURITY.md](SECURITY.md#reporting).
Contributions are under the [Apache-2.0](LICENSE) license.
