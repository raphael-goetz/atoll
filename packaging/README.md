# Packaging

Release packaging for Atoll. `cargo xtask dist` builds the release binaries
for the host and writes the archive, its checksum, the license bundle and the
manifest to `target/dist`. The [installation guide](../docs/guide/installation.md)
explains how operators use each piece.

| Path | Contents | Checked by |
|---|---|---|
| [assets.toml](assets.toml) | Provenance, license and approval of every archive member and embedded asset. Unlisted or unapproved material blocks `cargo xtask dist`. | `cargo test -p xtask` (inventory tests) and every `cargo xtask dist` run |
| [archive-readme.md](archive-readme.md) | The `README.md` at the root of each archive. | Archive member list |
| [install.sh](install.sh) | Installs an extracted archive on a systemd host. It downloads nothing and starts nothing. | `sh -n` and a dry run in the packaging tests |
| [systemd/](systemd/) | Hardened units for the all-in-one host and the control, node and proxy roles, the `atoll` system account and environment templates. | Packaging tests: unit sections, hardening keys and commands that match the CLI |
| [container/](container/) | One Dockerfile per role, built from a release archive, and a compose example. | Packaging tests: Dockerfile instructions, non-root users and exec-form entry points, compose structure |
| [licenses/](licenses/) | Canonical MIT and Apache-2.0 texts for crates that ship no license file. | `cargo xtask dist` refuses crates without any license text |

The release workflow in `.github/workflows/release.yml` runs `cargo xtask dist`
on each platform for a version tag and attaches the archives to a draft
release.
