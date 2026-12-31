# Continuous integration

[.github/workflows/ci.yml](../../.github/workflows/ci.yml)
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
`vendor/`, the workflow `ci.yml` itself, or any crate except `atoll-mapview`,
`atoll-site`, `atoll-studio`, `atoll-tide` and `atoll-voyage`.
No package of the Engine job builds these five.
Markdown is excluded here too. A test in `xtask` fails when a crate is left out
that the job builds.

The Engine job runs the network tests of `atoll-build`, `atoll-testkit`
and `atoll`. It also compares Studio's pages with those the host serves.
For a Studio-only change, run `cargo test -p atoll --test studio` locally
because the path filter skips Engine.

## Pull requests from forks

Only CI and Docs run on `pull_request`. Both use GitHub-hosted runners,
read-only access to repository contents and no repository secrets.
Checkouts disable credential persistence. Only `main` saves the shared caches.
Treat a book built from a pull request as unreviewed content. Neither workflow
publishes artifacts to a site or release.

Keep actions pinned to full commit hashes. Review workflow changes before
approving a run from a fork. The [workflow tests](../../xtask/src/packaging.rs)
check the pins and the permissions used by pull requests.

## Rust version

CI runs a fixed Rust version, currently 1.100.1. The files `ci.yml`, `docs.yml`,
`release.yml` and `site.yml` in `.github/workflows` set it in two places: the
workflow-level variable `RUSTUP_TOOLCHAIN` and the `toolchain` input of
every `dtolnay/rust-toolchain` step. The variable takes precedence over
`rust-toolchain.toml`, so rustup does not read that file in CI and each step
also lists the components and targets. Keep those lists in line with the file.

New stable releases bring new lints. Update all four workflow files and
fix the new Clippy findings in one change. Local work follows
`rust-toolchain.toml`, which selects
stable, so `rustc --version` can differ from the CI version.

[bench.yml](../../.github/workflows/bench.yml) is started by hand and has no
schedule, because a run costs a release build on a hosted runner. It compares the
work counters and memory of every server distro at 20 bots with the committed
baseline. It has not run on a hosted runner against that baseline yet, see
[Benchmarks per distro](../architecture/benchmarks.md#check-a-run-against-the-baseline).

## Run the checks locally

Start at the repository root with rustup. Keep an existing `CARGO_TARGET_DIR`
to reuse build artifacts. [rust-toolchain.toml](../../rust-toolchain.toml)
selects stable Rust, rustfmt, Clippy and both WASM targets. Install cargo-deny
once if the pinned version is missing.

```sh
cargo install cargo-deny --locked --version 0.22.3
```

### Fast checks

Formatting covers the workspace. The first dependency check uses
[deny.toml](../../deny.toml) for the full graph, including
engine dependencies. It reads package metadata without compiling Pumpkin.
The next three apply [deny-permissive.toml](../../deny-permissive.toml)
to each public library and its transitive dependencies. These trees need a
permissive license option even though the workspace allows GPL-3.0-only.

```sh
cargo fmt --all --check
cargo deny --locked --all-features check
cargo deny --locked --all-features --manifest-path crates/atoll-types/Cargo.toml --config deny-permissive.toml check licenses
cargo deny --locked --all-features --manifest-path crates/atoll-client/Cargo.toml --config deny-permissive.toml check licenses
cargo deny --locked --all-features --manifest-path crates/atoll-game-sdk/Cargo.toml --config deny-permissive.toml check licenses

CARGO_BUILD_WARNINGS=deny cargo clippy --locked --keep-going --workspace \
  --exclude atoll-wire --exclude atoll-pumpkin --exclude atoll-server --exclude atoll-build \
  --exclude atoll-testkit --exclude atoll-proxy --exclude atoll \
  --all-targets
cargo test --locked --no-fail-fast --workspace \
  --exclude atoll-wire --exclude atoll-pumpkin --exclude atoll-server --exclude atoll-build \
  --exclude atoll-testkit --exclude atoll-proxy --exclude atoll
cargo build --locked --target wasm32-unknown-unknown \
  -p atoll-types -p atoll-client -p atoll-content -p atoll-model \
  -p atoll-mapview -p atoll-ui -p atoll-studio -p atoll-tide -p atoll-voyage
cargo check --locked --target wasm32-wasip2 -p atoll-game-sdk
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace \
  --exclude atoll-wire --exclude atoll-pumpkin --exclude atoll-server --exclude atoll-build \
  --exclude atoll-testkit --exclude atoll-proxy --exclude atoll --no-deps
```

### Engine

```sh
CARGO_BUILD_WARNINGS=deny cargo clippy --locked --keep-going \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-build -p atoll-testkit -p atoll-proxy -p atoll \
  --all-targets
cargo build --locked \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-build -p atoll-testkit -p atoll-proxy -p atoll
cargo test --locked --no-fail-fast \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-build -p atoll-testkit -p atoll-proxy -p atoll
RUSTDOCFLAGS="-D warnings" cargo doc --locked \
  -p atoll-wire -p atoll-pumpkin -p atoll-server -p atoll-build -p atoll-testkit -p atoll-proxy -p atoll \
  --no-deps
```

### One-command network

The [process test](../../crates/atoll/tests/up.rs) uses a native asset fixture
when the browser bundle is absent. To exercise the embedded bundle and measure
[CL-047](../requirements/cloud.md#acceptance-and-affordability) on a Unix host, run

```sh
cargo xtask studio
cargo test -p atoll --features embed-studio --test up --test studio
cargo test -p atoll --features embed-studio --test up idle_management_rss -- --ignored --nocapture
```

On macOS 27.2.1 (Apple M1, eight logical CPUs, 16 GiB RAM), the test build
with embedded Studio measured **65.56 MiB combined RSS** in each of five
samples, below the provisional 256 MiB target. The test scales the lobby to
zero and waits for its confirmed exit. It samples once a second from 300
through 304 idle seconds, summing the host (control, API, Studio, remote MCP,
proxy and limbo) and its local node. These were the only two processes.
The number excludes active worlds, browsers and the test driver. Summing RSS
can count shared pages twice.

`a_hundred_idle_parts_add_less_than_64_mib` in the same program takes these
samples twice from one running network, before and after it installs a hundred
parts, and limits the difference to 64 MiB. A test build without optimization
can exceed 256 MiB without any part.

## Keeping runner minutes down

- **Classify changes** uses a sparse checkout and Git diffs. A docs-only PR
  skips Fast checks and Engine. The separate Docs workflow still builds the book.
- **Fast checks** share one Linux runner, toolchain setup, cache restore and
  target directory. Named steps identify the failing command. CI downloads
  a prebuilt cargo-deny binary. Only Clippy and rustdoc deny warnings, so
  setting a global `RUSTFLAGS` is unnecessary.
- **Engine** runs independently of fast checks after classification. It has
  100 minutes for a cold build. Its separate `atoll-engine` cache key lets
  weekly, manual and change-triggered runs reuse dependencies. Only `main`
  saves caches, limiting churn from short-lived branches. Keep the path filter,
  exclusions and package lists aligned with the
  [docs/architecture/crate-map.md](../architecture/crate-map.md).
  Cargo can still build an excluded package as a dependency of a selected one.
- [.github/dependabot.yml](../../.github/dependabot.yml)
  groups weekly version updates for Actions and excludes the pinned
  `vendor/pumpkin/` subtree. Update Cargo dependencies by hand. Dependabot
  resolves the workspace without the vendored engine and always fails.

## Build a release archive

For [your own installation](../guide/installation.md#build-an-archive-from-source),
`cargo xtask dist` accepts local changes and lists open reviews. It builds
only the platform archive and its checksum. Keep it private, as it includes
Minecraft data outside Atoll's license. `SOURCE.md` records local changes.
Use `cargo xtask dist --dry-run` to check the inputs without building archives.

The [game data review](../launch-checklist.md#before-publishing-binaries)
currently blocks publication. Once it is complete, run this from the repository root.

```sh
cargo xtask dist --release
```

Build releases only from the reviewed public revision. Open rights reviews
block publication. The task requires a clean Git checkout, checks it again
after building and archives the recorded
commit. For an extracted source archive, use the
[binary build instructions](../guide/installation.md#build-the-programs-from-a-source-archive-without-git).
The task builds Studio and the game templates, then the release binaries for the host with
the revision and commit date compiled in, and writes to `target/dist`:

- `atoll-<version>-<target>.tar.gz` and its `.sha256` file,
- `atoll-<version>-source.tar.gz`, the committed tree as corresponding
  source, and its `.sha256` file.

Before building, `dist --release` checks the committed source tree against
[the asset inventory](../../packaging/assets.toml). To run just that check,
use `cargo xtask source-inventory`. It reads both files and rules from
`HEAD`, ignoring local edits. Supply a full commit ID after the command to
review that revision instead. Each file needs an approved rule. A successful
check confirms file coverage and pins. It lists open rights reviews without
failing the source check. Those reviews still block `dist --release`.

The inventory matches [site artwork](site.md#for-developers), the Tide
palette and the banner by path. Inspect changed pictures for third-party
material and private details. A passing path check cannot do this for you.

For vendor data, compatibility tables, fonts, the slide deck, the sound
fixture and SDK examples, the Git object ID must also match. Review any
change and its redistribution terms before recording the new ID from
`git ls-tree HEAD -- <path>`. A directory ID covers all its contents.

The Studio bundle, game components and final archive members have separate
rules. Before archiving, the task runs each staged binary with `--version`.
The license bundle merges `cargo tree` for both native binaries, Studio on
`wasm32-unknown-unknown` and the SDK examples on `wasm32-wasip2`. The examples
share a dependency list that includes development dependencies. The license
index and `manifest.json` name the consumers of each crate. Packaging needs
every term in at least one license alternative, including any exception.
It keeps the supplied notices and adds canonical texts where available.
For composite licenses, review changes to the additional texts and their
attributions before updating the SHA-256 values in
[`xtask/src/dist.rs`](../../xtask/src/dist.rs). Wasmtime supplies the shared
Apache license with the LLVM exception for crates that omit it.
`--target TRIPLE` cross-builds without the smoke test.
`--out DIR` changes the output directory.

The Linux archives are built on Ubuntu 22.04. `--max-glibc 2.35` fails the
release when a binary needs a newer glibc, and `manifest.json` records the
measured minimum. The macOS archives use the Rust toolchain's default minimum
macOS version and are not notarized. A matching checksum alone does not
authenticate the publisher. Keep macOS protections enabled and build locally
from trusted source if a download is blocked.

A source build downloads crates. Unless `PUMPKIN_MINECRAFT_SERVER_JAR` points
to a local copy, it also downloads the vanilla server data that Pumpkin's build
reads. See the
[server build inputs](../../crates/atoll-server/README.md#build-inputs-and-offline-test).

The [licensing decision](../adr/0012-licensing.md) applies to every version,
including pre-releases. The binaries are GPL-3.0-only. Each archive copies
[LICENSE](../../LICENSE) to `COPYING`. The source for `atoll-types`,
`atoll-client` and `atoll-game-sdk` includes both license choices, MIT and
Apache-2.0. Follow `SOURCE.md` to rebuild from the matching source archive
without Git. Review the separate notices for game data, fonts and dependencies
before publishing.

| Archive member | Purpose |
|---|---|
| `atoll` | The single executable, with Studio embedded |
| `atoll-proxy` | Optional standalone Java proxy for split deployments |
| `systemd/` | Optional systemd units, the `atoll` account and environment templates |
| `examples/proxy.toml` | Template for `atoll-proxy` |
| `COPYING`, `SOURCE.md`, `PATCHES.md` | GPL-3.0 text, corresponding source and rebuild steps, and the vendored Pumpkin patch history |
| `licenses/` | Texts for every bundled crate, font and data notice, indexed in `licenses/README.md` |
| `manifest.json` | Version, source revision, build command, SHA-256 of every file and the resolved dependencies |

## Release and docs workflows

- [Release](../../.github/workflows/release.yml) creates a draft only for a
  version tag such as `v0.1.0`. It checks that the tag matches the
  workspace version, runs `cargo xtask dist --release` natively on Linux x86_64 and
  aarch64 (Ubuntu 22.04, glibc 2.35 at most) and macOS aarch64 and x86_64,
  verifies each archive and attaches the archives, the source archive and
  `SHA256SUMS` to a draft release. Planning needs no token permissions.
  Builds have read access. Only the draft release job can write to the repository.
- Every run checks the archive and source checksums, license files, clean
  source revision, member list and `--version` of both binaries. On Linux it also installs the
  archive on the runner as in the
  [installation guide](../guide/installation.md#install-as-a-systemd-service),
  runs `systemd-analyze verify` on the four units (any message about them
  fails the job), builds the four container images from the archive without
  pushing them, starts each once with `--version` and checks both compose
  profiles.
- A manual run is a dry run. Start it under Actions, Release, "Run workflow",
  or with `gh workflow run release.yml --ref main` (add
  `-f aarch64-unknown-linux-gnu=true` and so on for more targets). Only
  x86_64 Linux is selected by default to limit runner use. The archives stay as workflow artifacts and
  nothing is published. Turning `dry-run` off is accepted only on a version
  tag with all four targets selected.
- [Docs](../../.github/workflows/docs.yml) runs `cargo xtask docs` on changes
  to Markdown, `docs/`, `xtask/`, `packaging/` or `.github/workflows/docs.yml`
  and uploads the rendered book as an artifact.
- [Site](../../.github/workflows/site.yml) builds the landing page and the guide
  when a change on `main` touches them and puts them online with GitHub Pages.
  It runs only where the repository variable `PUBLISH_SITE` is `true`. The build
  can read the repository, and only the second job can publish the pages.
  [Set it up](site.md#let-github-build-and-upload-it).
- None of these workflows changes the jobs above. `cargo test -p xtask` parses their
  files, the systemd units, the Dockerfiles and the compose example, so a
  syntax error fails the fast checks.
