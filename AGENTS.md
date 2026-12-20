# Working on Atoll

## Before coding

1. Read [raphael-goetz/atoll/docs/ROADMAP.md](docs/ROADMAP.md). Identify the assigned step, prerequisites and acceptance check.
2. Read [raphael-goetz/atoll/docs/architecture/crate-map.md](docs/architecture/crate-map.md), then the relevant [ADRs](docs/adr/) and [requirements](docs/requirements/). Check the [style guide](docs/style-guide/) for Studio work.
3. Stay within that step. Preserve concurrent edits. Propose crate changes and unrelated fixes in the step report.

## Boundaries

- Write all code in Rust, including browser code, game logic and development automation. Use `xtask` for repository tools. Follow the crate map for documentation, configuration, WIT, generated CSS and static assets.
- Keep domain logic in Rust APIs. Define operations in `atoll-ops` and keep HTTP, MCP and CLI adapters thin. The default installation must work without external infrastructure or paid services.
- Only `atoll-wire` for the Java protocol and `atoll-pumpkin` for engine internals may depend directly on Pumpkin. Other crates use their Rust interfaces. Keep Pumpkin types behind those interfaces.
- Treat `vendor/pumpkin` as read-only outside assigned engine hook steps. Isolate each hook change so the orchestrator can make one commit per concern. Log each patch in [raphael-goetz/atoll/vendor/PATCHES.md](vendor/PATCHES.md), including the files, upstream status and reason.
- Keep `atoll-types`, `atoll-client` and `atoll-game-sdk` permissively licensed. Check their entire dependency trees for GPL code. The workspace-wide [license policy](deny.toml) alone cannot enforce this boundary.

## Implementation

- Inherit package fields, lints and dependency versions from [Cargo.toml](Cargo.toml). Limit features to what each crate and target needs. Unsafe code is forbidden.
- Use `thiserror` for typed library errors and `anyhow` for context at binary boundaries. Propagate or handle failures. Never use `unwrap` or `expect` outside tests.
- Use structured `tracing` events for logs. Keep credentials, personal data and private infrastructure details out of logs, fixtures and reports.

## Verification and handoff

Disk space is limited. Reuse `CARGO_TARGET_DIR` when set. Prefer package checks and tests, repeating them for each touched crate. Format changes with `cargo fmt -p <crate>` and verify the following gates.

```sh
cargo fmt --all --check
cargo check -p <crate>
cargo clippy -p <crate> --all-targets -- -D warnings
cargo test -p <crate>
```

Check affected browser crates with `--target wasm32-unknown-unknown` and the guest SDK with `--target wasm32-wasip2`. Use the [workspace checks](README.md#build-and-test) for workspace-wide changes. Run the step's acceptance check and report anything you could not verify.

Never commit, push, change Git remotes or edit Git configuration. The orchestrator handles Git operations. End with a step report covering what changed, how it was verified and what remains. Cite evidence as `owner/repo/path`. Say “not found” when evidence is missing.
