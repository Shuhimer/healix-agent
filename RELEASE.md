# Releases

For [maintainers](docs/development/maintainers.md).

1. Make a pull request that raises `version` in `Cargo.toml` (run `cargo check`, which
   changes `Cargo.lock`), dates the section in [CHANGELOG.md](CHANGELOG.md), and raises the version in
   [README.md](README.md).
2. When it is merged and CI has passed on `main`: Actions → "Release" → Run workflow, on
   `main`. It checks, builds and installs everything on each system and makes a **draft** with
   `SHA256SUMS`, bills of materials and signed build provenance. Pushing a tag `vX.Y.Z` does the same.
   If there was no macOS machine, run the failed jobs again until there is: CI may go without
   macOS, a release may not, because it needs all files.
3. Look at the draft: the commit, the files, the checksums, an installation.
4. Publish it. GitHub makes the tag, and the workflow "npm" publishes the
   seven npm packages of that release, unchanged. **npm never accepts the same version
   twice, so this cannot be undone.**
5. Install it from npm, and update an older version. Then make a second pull
   request that records what was seen in `.harness/evidence` and brings [PROGRESS.md](PROGRESS.md) and
   `.harness/state/current.json` up to date.

| File | Built on |
| --- | --- |
| `healix-vX.Y.Z-linux-{x86_64,aarch64}.tar.gz`, `.deb`, `.rpm` | Ubuntu, static musl |
| `healix-vX.Y.Z-macos-{aarch64,x86_64}.tar.gz` | macOS |
| `healix-vX.Y.Z-windows-{x86_64,aarch64}.zip`, `.msi` | Windows |
| `healix-agent-*.tgz` | the npm packages, with the same programs |
| `*.cdx.json`, `SHA256SUMS` | |

## Trying it without publishing

```sh
cargo xtask package       # dist/, for this system; --target T for another
cargo xtask test-install  # installs, upgrades and removes the archive
cargo xtask test-npm      # npm installs from a registry on this machine
```

## Once: npm trusts the workflow

No token is stored. For each of the seven packages, `@shuhimer/healix-agent` and
the one of each system, open Settings on npmjs.com and add a trusted publisher:

| Field | Value |
| --- | --- |
| Publisher | GitHub Actions |
| Organization or user | `Shuhimer` |
| Repository | `healix-agent` |
| Workflow filename | `npm.yml` |
| Environment name | `npm` |
| Allowed actions | `npm publish` as well; without it npm only accepts staged versions |

npm compares every letter, but does not check the values when they are saved.
Run the workflow "npm" without a tag to see which packages trust it; that
publishes nothing. A new publisher expires unless it publishes within two days,
so add them when a release is ready.

After the first release that was published this way, choose "Require two-factor
authentication and disallow tokens" under Publishing access of each package.

A package for another system has to exist before it can have a trusted
publisher. Its first version is published by hand or with a short-lived token.

## Signing

There is no Authenticode or GPG key in this repository, and none
must be added. To sign, give the release workflow access to a key service and
sign between `package` and `draft`. Provenance is checked with
`gh attestation verify FILE --repo shuhimer/healix-agent`.

## Compatibility

A minor version may migrate the database forward; older
programs refuse a newer one. The protocol of the previous minor version stays
supported.
