# Releases

1. CI is green on the commit, and the runs named in [PROGRESS.md](PROGRESS.md) are current.
2. Raise `version` in `Cargo.toml`, run `cargo check`, date the section in
   [CHANGELOG.md](CHANGELOG.md), `cargo xtask verify`, commit.
3. Tag `vX.Y.Z` and push the tag. The release workflow tests, builds on each
   platform, installs and removes every package, and makes a **draft** release
   with `SHA256SUMS`, bills of materials and signed build provenance.
4. Look at the draft, then publish it by hand.

| File | Built on |
| --- | --- |
| `healix-vX.Y.Z-linux-x86_64.tar.gz`, `.deb`, `.rpm` | Ubuntu, static musl |
| `healix-vX.Y.Z-linux-aarch64.tar.gz`, `.deb`, `.rpm` | Ubuntu on ARM, static musl |
| `healix-vX.Y.Z-windows-x86_64.zip`, `.msi` | Windows Server |
| `*.cdx.json`, `SHA256SUMS` | |

Local build: `cargo xtask package [--target T]`, then `cargo xtask test-install`.

**Signing.** There is no Authenticode or GPG key in this repository, and none
must be added. To sign, give the release workflow access to a key service and
sign between `package` and `draft`. Provenance is checked with
`gh attestation verify FILE --repo shuhimer/healix-agent`.

**Compatibility.** A minor version may migrate the database forward; older
programs refuse a newer one. The protocol of the previous minor version stays
supported.
