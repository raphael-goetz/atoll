# Continuous integration

[raphael-goetz/atoll/.github/workflows/ci.yml](../../.github/workflows/ci.yml)
runs on pull requests, pushes to `main`, manual dispatch and a weekly schedule.
A newer run on the same ref cancels the previous one.

| Event or change | Classify changes | Fast checks | Engine |
| --- | --- | --- | --- |
| Only `docs/**`, `design/**` or Markdown at any depth | Yes | Skip | Skip |
| Other push or PR without engine changes | Yes | Run | Skip |
| Engine change on a push or PR | Yes | Run | Run |
| **Run workflow** in Actions | Skip | Run | Run |
| Weekly, Mondays 03:17 UTC | Skip | Skip | Run |

An engine change touches the root `Cargo.toml` or `Cargo.lock`, anything under
`vendor/`, or the directory of one of the five packages in the engine commands
below. Markdown is excluded here too. Use **Run workflow** to check changes
to a shared dependency against the engine before the weekly run.

## Run the checks locally

Start at the repository root with rustup. Keep an existing `CARGO_TARGET_DIR`
to reuse build artifacts. [raphael-goetz/atoll/rust-toolchain.toml](../../rust-toolchain.toml)
selects stable Rust, rustfmt, Clippy and both WASM targets. Install cargo-deny
once if the pinned version is missing.

```sh
cargo install cargo-deny --locked --version 0.22.3
```

### Fast checks

Formatting covers the workspace. The first dependency check uses
[raphael-goetz/atoll/deny.toml](../../deny.toml) for the full graph, including
engine dependencies. It reads package metadata without compiling Pumpkin.
The next three apply [raphael-goetz/atoll/deny-permissive.toml](../../deny-permissive.toml)
to each public library and its transitive dependencies. These trees need a
permissive license option even though the workspace allows GPL-3.0-only.

```sh
cargo fmt --all --check
cargo deny --locked --all-features check
cargo deny --locked --all-features --manifest-path crates/atoll-types/Cargo.toml --config deny-permissive.toml check licenses
cargo deny --locked --all-features --manifest-path crates/atoll-client/Cargo.toml --config deny-permissive.toml check licenses
cargo deny --locked --all-features --manifest-path crates/atoll-game-sdk/Cargo.toml --config deny-permissive.toml check licenses

cargo clippy --locked --workspace \
  --exclude atoll-wire --exclude atoll-pumpkin --exclude atoll-server \
  --exclude atoll-testkit --exclude atoll-proxy \
  --all-targets -- -D warnings
cargo test --locked --workspace \
  --exclude atoll-wire --exclude atoll-pumpkin --exclude atoll-server \
  --exclude atoll-testkit --exclude atoll-proxy
cargo build --locked --target wasm32-unknown-unknown \
  -p atoll-types -p atoll-client -p atoll-content -p atoll-model \
  -p atoll-mapview -p atoll-ui -p atoll-studio
cargo check --locked --target wasm32-wasip2 -p atoll-game-sdk
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace \
  --exclude atoll-wire --exclude atoll-pumpkin --exclude atoll-server \
  --exclude atoll-testkit --exclude atoll-proxy --no-deps
```

### Engine

```sh
cargo clippy --locked \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-testkit -p atoll-proxy \
  --all-targets -- -D warnings
cargo build --locked \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-testkit -p atoll-proxy
cargo test --locked \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-testkit -p atoll-proxy
RUSTDOCFLAGS="-D warnings" cargo doc --locked \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-testkit -p atoll-proxy \
  --no-deps
```

## Keeping runner minutes down

- **Classify changes** uses a sparse checkout and Git diffs. A docs-only PR
  still gets a check result without starting a Rust runner.
- **Fast checks** share one Linux runner, toolchain setup, cache restore and
  target directory. Named steps identify the failing command. CI downloads
  a prebuilt cargo-deny binary. Only Clippy and rustdoc deny warnings, so
  setting a global `RUSTFLAGS` is unnecessary.
- **Engine** runs independently of fast checks after classification. It has
  100 minutes for a cold build. Its separate `atoll-engine` cache key lets
  weekly, manual and change-triggered runs reuse dependencies. Only `main`
  saves caches, limiting churn from short-lived branches. Keep the path filter,
  exclusions and package lists aligned with the
  [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
  Cargo can still build an excluded package as a dependency of a selected one.
- [raphael-goetz/atoll/.github/dependabot.yml](../../.github/dependabot.yml)
  groups weekly version updates by ecosystem, one group for Actions and one
  for Cargo. Both exclude the pinned `vendor/pumpkin/` subtree.
