# Contributing to Atoll

A useful first contribution can be a missed step in the [quickstart](docs/guide/quickstart.md),
a smaller way to reproduce a bug, or a test for a [known problem](docs/STATUS.md#known-issues-and-follow-ups).
Follow the [code of conduct](CODE_OF_CONDUCT.md). Report [security issues privately](SECURITY.md).

## Pick a change

Search the repository's **Issues** tab first. For a small fix,
open a pull request directly. For a feature, a new dependency or a change to a
crate boundary, describe the problem in an issue before investing in a large patch.
Say who needs it and how they would know it worked.

Atoll should run on one machine with embedded storage. Keep paid services,
external databases, containers and AI optional. We don't aim to load Java
plugins, bridge Bedrock clients or reproduce every vanilla mechanic. See the
[vision](docs/vision.md) and [crate map](docs/architecture/crate-map.md).

## Build and test

Fork the repository, clone your fork and work on a branch. Install Rust with
[rustup](https://rustup.rs/). The [toolchain file](rust-toolchain.toml) selects
stable Rust, rustfmt, Clippy and the browser and game targets. Run commands
from the repository root. Start small to save disk space. For example, to
work on the API client, run

```sh
cargo build --locked -p atoll-client
cargo fmt -p atoll-client
cargo fmt --all --check
cargo clippy --locked -p atoll-client --all-targets -- -D warnings
cargo test --locked -p atoll-client
cargo check --locked -p atoll-client --target wasm32-unknown-unknown
```

Substitute the crate you changed. Use the last check for browser crates and
`--target wasm32-wasip2` for `atoll-game-sdk`. Add a regression test for a bug
and check a failure case for new behavior. For broader changes, follow the
[CI commands](docs/development/ci.md#run-the-checks-locally), including the
separate license checks for the three permissive libraries.

- To [run a network](README.md#run-from-source), build Studio and the game
  templates first. Check the [server build inputs](crates/atoll-server/README.md#build-inputs-and-offline-test)
  before working offline.
- For the book, update [the contents](docs/SUMMARY.md) when adding a chapter.
  Run `cargo xtask docs` to build it and check links.
- For Studio, follow the [style guide](docs/style-guide/README.md). Check
  keyboard use, a narrow window and reduced motion.

## Where the code goes

Write Rust, including browser code, games and development tools. Put repository
tasks in [xtask](xtask/). Keep domain rules in the crate that owns the data.

For example, to change who may open a game, put the permission, scope, inputs,
risk and result in **one operation** in [atoll-ops](crates/atoll-ops/).
Studio, the CLI, HTTP and MCP should reach the same decision. For writes,
test dry-run, plan and apply, including what happens if access changes between
planning and applying. [Add an operation](docs/guide/add-an-operation.md)
walks through a read and a write. See [the operation registry](docs/architecture/operations.md)
for the contract.

Only `atoll-wire` and `atoll-pumpkin` talk directly to Pumpkin. Discuss engine
changes first. Keep each patch separate and record its files, reason and
upstream status in [the patch log](vendor/PATCHES.md). Keep GPL dependencies
out of `atoll-types`, `atoll-client` and `atoll-game-sdk`, even indirectly.

## Send a pull request

Keep one concern per commit. Explain the behavior before and after, link the
issue if there is one, and list the checks you ran and anything you couldn't
verify. Update the guide when a command or workflow changes. Use invented
data in examples and remove secrets and personal details from logs and images.

The maintainer reviews scope, behavior, tests, compatibility and licensing.
Anyone can review or try the patch. Address feedback on the branch. The
[maintainer](GOVERNANCE.md) decides whether to merge and explains requested
changes or a decision to close.

Submit work you have the right to share under the [license of the part you
change](README.md#license). Contributions to the three dual-licensed libraries
must be available under both options. There is no separate contributor
agreement. Include provenance and terms for third-party material. Leave
Minecraft assets, server archives and private worlds out of the repository.
