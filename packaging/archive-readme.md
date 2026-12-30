# Atoll

Atoll is a Rust game maker for Minecraft Java Edition servers and networks.
This archive holds one build for one platform. Check `SOURCE.md` before
sharing anything. A personal build contains Minecraft data outside Atoll's
license. Keep it on your own computer. `manifest.json` names the version,
target, source revision and distribution type.

| File | Purpose |
|---|---|
| `atoll` | The single executable: CLI, `atoll up`, control plane, node agent, proxy, API, MCP and the embedded Studio. It also runs the game servers it supervises. |
| `atoll-proxy` | Optional standalone Java proxy for split deployments. |
| `systemd/` | Optional systemd units for the all-in-one host and the split control, node and proxy roles, the `atoll` system account and environment templates. |
| `examples/proxy.toml` | Configuration template for `atoll-proxy`. |
| `COPYING`, `SOURCE.md`, `PATCHES.md` | GPL-3.0 license, source and build instructions, and the patch history of the vendored Pumpkin engine. |
| `licenses/` | License texts of every bundled dependency, font and data notice. |
| `manifest.json` | Checksums of every file, the dependency list and the build inputs. |

## Start a network

```sh
./atoll up
```

The first start asks for a password for Studio. Open the printed Studio URL,
sign in as `owner` and connect Minecraft Java Edition 26.4.1 to `127.0.0.1:25565`. Press
Ctrl-C to stop. Data lives in `~/.atoll/control`. Pass the same `--data-dir DIR`
to every command to use another directory.

Before inviting players, save who may join in **Settings → Joining**.
Everyone who is not banned can join by default. Configure chat rules too.
Then stop Atoll and run `./atoll up --friends`. It opens TCP port 25565 for
the game and 8081 for resource packs. Studio stays on this computer.

The default installation needs no database, container runtime or paid
service. It contacts only Mojang's session service during online login and
sends no telemetry or update checks.

## Install as a service

On Linux with systemd, copy `atoll` and `atoll-proxy` to `/usr/local/bin`,
create the `atoll` account from `systemd/atoll.sysusers`, copy the environment
templates to `/etc/atoll` and the units to `/etc/systemd/system`. The
installation guide in the Atoll book lists each command. Nothing starts until
you enable a unit.

The Atoll book (`cargo xtask docs` in the source tree) covers installation,
the quickstart, upgrades, backups, troubleshooting and container images.

## License

The Atoll binaries are GPL-3.0-only. See `COPYING` for the full text and
`SOURCE.md` for rebuild instructions. Only a public release comes with a
matching source archive. Keep your local edits to rebuild a personal archive.
In the source, `atoll-types`, `atoll-client` and `atoll-game-sdk` are available
under MIT OR Apache-2.0, at your choice.

The Pumpkin authors license their engine under GPL-3.0-only. See `PATCHES.md`
for Atoll's changes and `licenses/README.md` for the dependencies and separate
notices for game data and fonts.

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.
