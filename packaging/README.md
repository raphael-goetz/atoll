# Packaging

Run `cargo xtask dist` for your own host. It writes the archive and checksum
to `target/dist`. Keep them private. Only `cargo xtask dist --release` checks
publication approval and creates the matching source archive. The
[game data review](../docs/launch-checklist.md#before-publishing-binaries)
currently blocks publication.
The [installation guide](../docs/guide/installation.md)
explains how operators use each piece.

The packager checks the archive contents and permissions before writing
the checksum. Only one packager can publish in the directory at a time.
A crash between the two renames can leave a mismatched pair. Rerun the
command after an interruption and verify the checksum before distribution.

| Path | Contents | Checked by |
|---|---|---|
| [assets.toml](assets.toml) | Source, game component, Studio and archive rules. Changed object IDs and unlisted or unapproved files block publication. | [`cargo xtask source-inventory`](../docs/development/ci.md#build-a-release-archive) for the committed source, `cargo test -p xtask` and every `cargo xtask dist --release` run |
| [archive-readme.md](archive-readme.md) | The `README.md` at the root of each archive. | Archive member list |
| [systemd/](systemd/) | Hardened units for the all-in-one host and the control, node and proxy roles, the `atoll` system account and environment templates. | Packaging tests: unit sections, hardening keys and commands that match the CLI |
| [container/](container/) | One Dockerfile per role, built from a release archive, and a compose example. | Packaging tests: Dockerfile instructions, non-root users and exec-form entry points, compose structure |
| [licenses/](licenses/) | Canonical MIT and Apache-2.0 texts for crates that ship no license file. | `cargo xtask dist` refuses crates without any license text |

This directory holds configuration and assets only, no scripts (see
[the crate map](../docs/architecture/crate-map.md)). The installation guide
lists the manual install steps.

The release workflow in `.github/workflows/release.yml` runs `cargo xtask dist --release`
on each platform for a version tag and attaches the archives to a draft
release. Its manual dry run also installs the units on the Linux runner, runs
`systemd-analyze verify` on them and builds and starts every container image
without pushing it.
