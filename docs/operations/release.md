# Releasing

1. Set the version in `Cargo.toml` and head the changes in `CHANGELOG.md` with it.
2. Push the tag `vX.Y.Z`, or run the workflow "Release" on `main` in the
   browser; GitHub then makes the tag when the draft is published. It checks,
   builds and installs everything on each system and makes a draft release.
3. Look at the draft and publish it. The workflow "npm" then publishes the
   seven npm packages of that release, unchanged. npm never accepts the same
   version twice, so this cannot be undone.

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

## Trying it without publishing

```sh
cargo xtask package     # dist/*.tgz, for this system
cargo xtask test-npm    # npm installs them from a registry on this machine
```
