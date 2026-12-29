# Install Atoll on a server

These steps install Atoll as a service that starts with your Linux server.
You need systemd and permission to become `root`. Atoll is pre-alpha and
there is no binary release yet. [Build a personal archive](#build-an-archive-from-source)
first. Read the [known issues](../STATUS.md#known-issues-and-follow-ups)
before opening the game to the internet.

To try Atoll on your own computer first, follow the
[Quickstart](quickstart.md). To run it with Docker, follow
[Run Atoll in containers](containers.md).

## Platforms

| Archive name contains | Runs on |
|---|---|
| `x86_64-unknown-linux-gnu` | Linux on a 64-bit Intel or AMD processor, for example Ubuntu 22.04 or Debian 12 |
| `aarch64-unknown-linux-gnu` | Linux on a 64-bit Arm processor |
| `aarch64-apple-darwin` | macOS on Apple silicon |
| `x86_64-apple-darwin` | macOS on Intel |

The macOS archives are not notarized. If macOS blocks a download, leave its
protections on and [build from source you trust](quickstart.md#start-from-source).

Linux needs glibc 2.35 or newer. `ldd --version` shows yours. Atoll plans with
at least 3 processor cores and 2,816 MiB of memory, so take a server that has
more than that.

## Verify a download

A checksum from the same download can detect damage. It cannot tell you who
published the archive. Check the source independently before running anything.

1. In a terminal, go to the folder containing the archive for your platform
   and its `.sha256` file. Use your archive's name in the commands below.
2. Check the archive. Continue only if the answer is `OK`.

   ```sh
   sha256sum -c atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz.sha256
   ```

   On macOS, use `shasum -a 256 -c` in place of `sha256sum -c`.
3. Unpack it and go into the folder.

   ```sh
   tar -xzf atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz
   cd atoll-0.0.0-x86_64-unknown-linux-gnu
   ```

`README.md` in the folder says what each file is for. `./atoll --version`
shows the version.

## Build an archive from source

Install Git and [Rust with rustup](https://rustup.rs/). If you already have
the source, run just the last command from its root. Local changes are fine.

```sh
git clone https://github.com/raphael-goetz/atoll
cd atoll
cargo xtask dist
```

**Use this archive only on your own machines.** It contains Minecraft data
outside Atoll's license. The build names the open [rights reviews](../launch-checklist.md#before-publishing-binaries). Keep your local
changes if you need to rebuild. The archive's `SOURCE.md` records when the
checkout had changes.

The archive and its `.sha256` file are in `target/dist`. The archive runs
on the same kind of computer as the one that built it. For a Linux server, build
on Linux. Copy the archive and checksum to the server and
[verify them](#verify-a-download). Developers find the details in [Build a release
archive](../development/ci.md#build-a-release-archive).

### Build the programs from a source archive without Git

An extracted source archive has no Git history. From its root, with Rust
installed, build the programs for this machine.

```sh
cargo xtask studio
cargo xtask games
cargo build --locked --release -p atoll -p atoll-proxy --features atoll/embed-studio,atoll/embed-games
```

With the default Cargo settings, look in `target/release` for `atoll` and
`atoll-proxy`. This builds the programs with unknown revision and date. To
include the release metadata, use the build line from the binary archive's
`SOURCE.md` for the last command. To package a public release with
`cargo xtask dist --release`, use the matching clean Git checkout.

## Install as a systemd service

1. Become `root` and stay in the unpacked folder. `sudo -s` does both.
2. Copy the programs and their documents.

   ```sh
   install -m 0755 atoll atoll-proxy /usr/local/bin/
   install -d -m 0755 /usr/local/share/doc/atoll
   cp -R README.md COPYING SOURCE.md PATCHES.md manifest.json licenses /usr/local/share/doc/atoll/
   ```

3. Create the system account `atoll` and its folder.

   ```sh
   install -D -m 0644 systemd/atoll.sysusers /etc/sysusers.d/atoll.conf
   systemd-sysusers /etc/sysusers.d/atoll.conf
   install -d -m 0700 -o atoll -g atoll /var/lib/atoll
   ```

4. Copy the settings. Do this only the first time: it overwrites files that
   you have edited.

   ```sh
   install -d -m 0755 /etc/atoll
   install -m 0600 systemd/atoll.env systemd/control.env systemd/node.env /etc/atoll/
   install -m 0644 examples/proxy.toml /etc/atoll/proxy.toml
   ```

5. Copy the services and check them.

   ```sh
   install -m 0644 systemd/*.service /etc/systemd/system/
   systemctl daemon-reload
   systemd-analyze verify /etc/systemd/system/atoll*.service
   ```

6. Leave `ATOLL_UP_ARGS=` empty in `/etc/atoll/atoll.env` and keep the ports
   closed in the firewall. Create the owner account on a fresh install.
   To [restore a backup](restore.md), do that instead of creating an owner.
   The command asks twice for a password with at least
   12 characters and does not show it.

   ```sh
   sudo -u atoll atoll auth bootstrap --data-dir /var/lib/atoll/control
   ```

   It answers with an `account_id`. If it says `Owner already initialized`, the
   account exists, and you can go on. If your server has no `sudo`, write
   `runuser -u atoll --` in place of `sudo -u atoll`.

7. Start Atoll on loopback. It now also starts with the machine.

   ```sh
   systemctl enable --now atoll.service
   ```

8. Wait for `Atoll is ready` and check that Minecraft shows `127.0.0.1:25565`
   with the Java version. Press Ctrl-C to stop reading. Atoll keeps running.

   ```sh
   journalctl -u atoll.service -f
   ```

   If the message does not come within two minutes, press Ctrl-C and run
   `systemctl status atoll.service`. Look the message up in
   [Troubleshooting](troubleshooting.md#services).

## Open Studio

Studio listens only on the server itself, so nobody can reach it from the
internet. Open a tunnel to it.

1. On your own computer, run this and leave the window open. Replace `you` and
   `server.example.org`.

   ```sh
   ssh -L 127.0.0.1:8080:127.0.0.1:8080 you@server.example.org
   ```

2. Open `http://127.0.0.1:8080/` in your browser. Use exactly this address:
   with `localhost` or another port you cannot sign in. If port 8080 on your
   computer is taken, stop the Atoll that runs there first.
3. Sign in as `owner`.
4. In **Settings**, **Joining**, save [who can join](who-can-join.md).
   Everyone who is not banned can join by default. For a private game choose
   **Only people I invite** and add your players.

## Open the systemd service to players

1. After saving the joining rules, replace the empty line starting with
   `ATOLL_UP_ARGS=` in `/etc/atoll/atoll.env` on the server.

   ```ini
   ATOLL_UP_ARGS=--friends
   ```

2. Restart as root. Check the latest start for ports 25565 and 8081.

   ```sh
   systemctl restart atoll.service
   journalctl -u atoll.service -f
   ```

3. Allow TCP 25565 for the game and TCP 8081 for resource packs in the
   server and provider firewalls. Leave Studio's port 8080 closed.
   If you [host packs elsewhere](../architecture/pack-hosting.md#remote-clients)
   with `--pack-base-url`, only open 25565.
4. Connect Minecraft Java 26.4.1 to the address of your server.

Next, [set up backups](backups.md). If you forget the password, [choose a new
one on the server](invite-helpers.md#i-forgot-my-password).

## Size an all-in-one host

Atoll plans its servers with all processor threads and 70 percent of the
memory of the machine. You need to set nothing. To give it more or less, see
[Run more servers on one machine](machine-limits.md).
How Atoll works out the numbers is in
[Limits of the machine](../architecture/service-units.md#limits-of-the-machine).

## Allow a backup repository

Atoll may write backups to `/var/lib/atoll/backups`. That folder is on the same
disk as your network, so a broken disk costs you both. To use another disk:

1. Mount the disk at `/srv/atoll-backups`. Then give that folder to Atoll.

   ```sh
   install -d -m 0700 -o atoll -g atoll /srv/atoll-backups
   findmnt /srv/atoll-backups
   ```

   The second command must show the disk. **If it shows nothing, the folder is
   still on the old disk.**

2. Open the settings of the service.

   ```sh
   systemctl edit atoll.service
   ```

3. Add these lines and save.

   ```ini
   [Service]
   ReadWritePaths=/srv/atoll-backups
   ```

4. Restart Atoll. This disconnects all players.

   ```sh
   systemctl restart atoll.service
   ```

5. Use `/srv/atoll-backups` when you [set up backups](backups.md).

The folder cannot be in `/home`, `/root`, `/tmp` or `/var/tmp`. The service
cannot see those.

## Uninstall

1. Stop the service.

   ```sh
   systemctl disable --now atoll.service
   ```

2. Delete `/usr/local/bin/atoll`, `/usr/local/bin/atoll-proxy` and
   `/etc/systemd/system/atoll*.service`.
3. Your network is still in `/var/lib/atoll` and its settings are in
   `/etc/atoll`. **The first folder also holds your backups**, in
   `/var/lib/atoll/backups`, unless you chose another disk. Delete both only if
   you never need them again.
4. If you use nothing of Atoll any more, delete the documents in
   `/usr/local/share/doc/atoll`, `/etc/sysusers.d/atoll.conf` and
   `/etc/systemd/system/atoll.service.d`. The account `atoll` stays until you
   delete it with `userdel atoll`.

## More than one machine

Use one machine for now. The archive includes [separate services](../architecture/service-units.md),
but a node on another machine [cannot start game servers yet](../STATUS.md#not-usable-yet-on-a-real-installation).
