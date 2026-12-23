# Releasing

1. Set the version in `Cargo.toml` and head the changes in `CHANGELOG.md` with it.
2. Push the tag `vX.Y.Z`, or run the workflow "Release" on `main` in the
   browser; GitHub then makes the tag when the draft is published. It checks,
   builds and installs everything on each system and makes a draft release.
3. Look at the draft and publish it. The workflow "npm" then publishes the
   seven npm packages of that release, unchanged. npm never accepts the same
   version twice, so this cannot be undone.

## Once, before the first npm release

The packages are `@shuhimer/healix-agent` and one for each system. Only the npm
account or organization `shuhimer` can publish in that scope.

1. In the GitHub repository, create the environment `npm`, if wanted with
   people who must approve.
2. On npmjs.com, create a granular access token that may publish and bypasses
   two-factor authentication, for all packages (those that do not exist yet
   cannot be chosen), with a short life. Save it as the secret `NPM_TOKEN` of
   that environment. Running the workflow "npm" without a tag shows whether the
   token has these properties and publishes nothing.
3. Publish the first release as above.
4. For each of the seven packages on npmjs.com, add a trusted publisher: this
   repository, workflow `npm.yml`, environment `npm`. Then delete the secret
   and the token. From then on no secret is stored.

## Trying it without publishing

```sh
cargo xtask package     # dist/*.tgz, for this system
cargo xtask test-npm    # npm installs them from a registry on this machine
```
