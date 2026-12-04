# Contributing

Use the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml).
From the repository root, run the checks used by CI.

```sh
cargo fmt --all -- --check
cargo test --locked --workspace --all-features
cargo doc --locked --workspace --all-features --no-deps
```

When reporting a bug, include a minimal request or query that reproduces
it, the enabled Cargo features, and your operating system. Tests that use
HTTP should use a local server so CI can run without a public endpoint.

The [design notes](DESIGN.md) describe which parts belong in the core and
which belong in an integration crate.
