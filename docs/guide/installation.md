# Install Atoll on a server

Atoll will start when your Linux server boots. You'll sign in to Studio
from your own computer and decide when to let players connect.

**You need** a Linux server with systemd, permission to run commands as
`root` and an SSH account for remote access. These instructions use a
[personal archive](#build-an-archive-from-source) built for your server.

> **Careful.** Atoll is pre-alpha. Check the [known issues](../STATUS.md#known-issues-and-follow-ups)
> before opening the game to the internet.

To try Atoll on your computer, use the [quickstart](quickstart.md).
For Docker, follow [Run Atoll in containers](containers.md).

## Platforms

| Archive name contains | Runs on |
|---|---|
| `x86_64-unknown-linux-gnu` | Linux on a 64-bit Intel or AMD processor |
| `aarch64-unknown-linux-gnu` | Linux on a 64-bit Arm processor |
| `aarch64-apple-darwin` | macOS on Apple silicon |
| `x86_64-apple-darwin` | macOS on Intel |

The macOS archives are not notarized. If macOS blocks a download, leave its
protections on and [build from source you trust](quickstart.md#start-from-source).

On Linux, compare the version from `ldd --version` with
`requirements.glibc` in the unpacked `manifest.json`. Your server needs
at least that version of glibc, a Linux system library. A personal archive
built on a newer Linux system may need a version newer than 2.35.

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

Install the [source build tools](quickstart.md#start-from-source). If you
already have the source, run just the last command from its folder.
Local changes are fine.

```sh
git clone https://github.com/raphael-goetz/atoll
cd atoll
cargo xtask dist
```

If your server has glibc 2.35, use this last command instead.

```sh
cargo xtask dist --max-glibc 2.35
```

This checks both programs and stops if either requires a newer glibc.
If the check fails, rebuild on Linux with glibc 2.35 or earlier for the
same kind of processor. The option only checks compatibility.

> **Careful.** Keep this archive on your own machines. It contains Minecraft
> data outside Atoll's license. The build lists the open
> [rights reviews](../launch-checklist.md#before-publishing-binaries).

Keep your local changes for a rebuild. The archive's `SOURCE.md` records
whether you built with changes.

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

1. In the unpacked folder, run `sudo -s` to become `root`.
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

4. Copy the settings **only on a fresh install**. This overwrites any edits.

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

7. Start Atoll with access limited to this server. It will start on boot too.

   ```sh
   systemctl enable --now atoll.service
   ```

8. Read the log. Look for `Atoll is ready` and the Minecraft address
   `127.0.0.1:25565`. Only the server itself can use this address.
   Press Ctrl-C to stop reading the log. Atoll keeps running.

   ```sh
   journalctl -u atoll.service -f
   ```

   If startup stops with an error, press Ctrl-C and run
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

2. Open `http://127.0.0.1:8080/` in your browser. Use that exact address.
   Studio checks the address when you sign in. If another program on your
   computer uses port 8080, free it before opening the tunnel.
3. Sign in as `owner`.
4. Open **Settings** → **Joining** and save [who can join](who-can-join.md).
   Everyone who is not banned can join by default. For a private game choose
   **Only people I invite** and add your players.
5. [Set up the chat filter](moderation.md#before-you-invite-players).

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

**It worked if you can join the lobby from your computer and see yourself
in Studio.** If you forget the password, [choose a new
one on the server](invite-helpers.md#i-forgot-my-password).

## Size an all-in-one host

Atoll starts with all available processor threads and 70% of available
memory. It plans for at least 3 cores and 2,816 MiB even on smaller machines.
These are planning figures. Leave space for the system and other programs.
To change them, see
[Run more servers on one machine](machine-limits.md).
How Atoll works out the numbers is in
[Limits of the machine](../architecture/service-units.md#limits-of-the-machine).

## Allow a backup repository

Atoll may write backups to `/var/lib/atoll/backups`. That folder is on the same
disk as your network, so a broken disk costs you both. To use another disk:

1. As root, mount the disk at `/srv/atoll-backups`. Check the mount before
   giving the folder to Atoll.

   ```sh
   findmnt /srv/atoll-backups && install -d -m 0700 -o atoll -g atoll /srv/atoll-backups
   ```

   `findmnt` must show the disk. **If it shows nothing, the folder is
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

Keep backups outside `/home` and `/root`, which the service can't see.
Avoid `/tmp` and `/var/tmp` too. The service has private temporary folders.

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

## Next

- [Set up backups](backups.md) keeps a second copy off the server.
- [Invite a helper](invite-helpers.md) gives someone their own Studio account.
- [Check machine limits](machine-limits.md) helps you make room for more games.
