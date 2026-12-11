# Contributing

Use the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml).
From the repository root, run the checks used by CI.

```sh
cargo fmt --all -- --check
cargo test --locked --workspace --all-features
cargo doc --locked --workspace --all-features --no-deps
```

### Browser tests

Install the `wasm32-unknown-unknown` Rust target, the version of
`wasm-bindgen-test-runner` matching `wasm-bindgen` in `Cargo.lock`, and a
matching Chrome or Edge WebDriver. Run these from the repository root
with the runner and driver on `PATH`.

```sh
rustup target add wasm32-unknown-unknown
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
WASM_BINDGEN_TEST_WEBDRIVER_JSON="$PWD/.github/wasm-webdriver.json" \
CARGO_PROFILE_TEST_DEBUG=0 \
cargo test --locked --target wasm32-unknown-unknown -p cx-query -p cx-query-gpui --test browser
```

When reporting a bug, include a minimal request or query that reproduces
it, the enabled Cargo features, and your operating system. Tests that use
HTTP should use a local server so CI can run without a public endpoint.

The [design notes](DESIGN.md) describe which parts belong in the core and
which belong in an integration crate.

### Documentation

The guide in [docs](docs) is an [mdBook](https://rust-lang.github.io/mdBook/).
Preview it while you edit:

```sh
mdbook serve docs --open
```
