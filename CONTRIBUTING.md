# Contributing

```sh
cargo xtask bootstrap     # checks tools, fetches dependencies
cargo xtask verify        # format, lint, tests, documents
```

You need Rust (the version in `rust-toolchain.toml` is installed by rustup),
git and a C compiler; on Windows the MSVC build tools. The rules are in
[AGENTS.md](AGENTS.md), more about the code in
[docs/development](docs/development/README.md).

A change comes with a test that fails without it. Keep pull requests to one
subject. Security problems: see [SECURITY.md](SECURITY.md).
