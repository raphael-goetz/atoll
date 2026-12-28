# Quickstart

These steps take a release archive to a running network with a lobby, the
proxy with limbo, Studio and MCP on one machine. They need no database,
container runtime or account other than a Minecraft Java account for playing.
Replace the archive name with the one for your platform from
[Installation](installation.md#platforms).

1. Download the archive for your platform and its `.sha256` file from the
   release page, or build both from source with `cargo xtask dist`
   ([Installation](installation.md#build-an-archive-from-source)). In the
   folder with both files (`target/dist` after a build), verify the checksum.
   Continue only if it passes. On macOS use `shasum -a 256 -c` in place of
   `sha256sum -c`. Replace the version and target in all three commands.

   ```sh
   sha256sum -c atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz.sha256
   tar -xzf atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz
   cd atoll-0.0.0-x86_64-unknown-linux-gnu
   ```

   If macOS blocks the verified executable, see
   [Troubleshooting](troubleshooting.md).

2. Start Atoll.

   ```sh
   ./atoll up
   ```

   The first start asks for a password for Studio and asks for it once more.
   What you type stays hidden. Choose at least 12 characters (at most 1024
   bytes) and keep the password in a safe place, because Atoll cannot set a new
   one yet. After three failed tries Atoll stops, and you can start it again.

   It logs its start as JSON lines. After a few seconds it prints

   ```text
   Atoll is ready.

     Studio     http://127.0.0.1:8080/, sign in as owner
     Minecraft  127.0.0.1:25565, with Java Edition 26.4.1

   Press Ctrl-C to stop.
   ```

   A service or a script has no terminal to ask in. Create the owner before the
   first start there, with the password as one line on stdin or at the hidden
   prompt. This works only while Atoll is stopped, because only one program can
   use its data folder at a time.

   ```sh
   ./atoll auth bootstrap
   ```

3. Open a second terminal in the **same unpacked folder**. Show the live
   endpoints, process IDs and the lobby.

   ```sh
   ./atoll status
   ```

   Once the lobby has started, the output lists the lobby instance with
   `"phase": "ready"` and reports `ready` as `true`. Add `--json` for
   machine-readable output. The output also has the address for agents (`mcp`).

4. Open [Studio](http://127.0.0.1:8080/) and sign in as `owner`. Connect a
   Minecraft Java 26.4.1 client to `localhost:25565`. **Home** shows the
   lobby and its player count. With `network.read`, the `network.join`
   operation in your network shows the Java port and game hosts. It shows the
   private address the proxy listens on only with `network.write`.
   A loopback address works only on the computer running Atoll. To play with
   others, see [Let friends join](#let-friends-join).
   Under **Settings**, **Joining** you give the network a name and a picture
   for the [server list](publish-content.md#name-and-picture-in-the-server-list).

   A fresh lobby is an empty world with a stone platform of 9 by 9 blocks at
   the spawn. Players who step off it are put back on it. A lobby that Atoll
   deploys cannot bring a map yet. A server that you start yourself can, and
   then has no platform, see
   [Serving a lobby](../architecture/distros.md#serving-a-lobby).

5. To use the command line, sign in once. The password prompt stays hidden and
   the session is saved for your user only. Later commands use this host until
   `./atoll auth logout`, or until the session ends after 30 minutes without
   use or 12 hours in total.

   ```sh
   ./atoll auth login
   ./atoll system info
   ./atoll ops list
   ```

6. On **Home**, choose **Set up backups**. Enter a folder on another disk,
   save the recovery key and start. Keep two copies of the key somewhere else
   than this computer. You need it to [restore the network](upgrades.md#restore).
   Without a browser, [use the terminal](upgrades.md#set-up-backups-in-a-terminal).

7. To let somebody help you, open **Settings → Team** and choose **Invite
   somebody**. Enter a name, choose what they may do and copy the invitation.
   It holds the address of Studio, the sign-in name and a password that is
   shown only once. Send it privately. The password works for 7 days. At
   the first sign-in they choose their own. If the 7 days are over or the
   password got lost, choose **New password** in the menu next to the name.
   If Studio is at `127.0.0.1`, they can only sign in on this computer, see
   `--listen-api` in [Troubleshooting](troubleshooting.md). A role applies to
   your network. The auditor role is the exception and covers the whole
   installation. To let somebody manage the team as well, give them
   **Administrator** for **All networks** under **Manage access**.

8. Press Ctrl-C in the first terminal. Atoll drains the lobby and stops.
   `./atoll status` then reports that Atoll is no longer running. Starting
   it again reuses the network, its keys and the saved lobby target.

Atoll keeps its data in `~/.atoll/control`. Pass the same `--data-dir DIR` to
`auth bootstrap`, `up` and `status` to use another directory. If port 8080 or
25565 is taken, add `--listen-api 127.0.0.1:PORT` or
`--listen-public 127.0.0.1:PORT` to `./atoll up`. Use the printed addresses
for Studio and Minecraft. With another API port, sign in with
`./atoll auth login --server http://127.0.0.1:PORT`. For isolated tests on one
machine, `./atoll up --offline-dev` skips Mojang account verification and
accepts only loopback players. [Test bots](test-bots.md) can join such a
network and be steered from a file.

## Let friends join

At first only this computer can join. To let others in, stop Atoll with Ctrl-C
and start it with

```sh
./atoll up --friends
```

Players on other computers can then reach two ports of this computer: 25565
for the game and 8081 for resource packs. Port 8081 answers only requests for
published packs. Studio, the API and MCP stay on this computer. Every player
still needs their own Minecraft account. Strangers can find an open server.
**Settings > Joining** in Studio decides who comes in.

- **In your home network** friends join at the address Atoll prints, for
  example `192.168.1.20`.
- **From elsewhere** you first forward the TCP ports 25565 and 8081 to this
  computer in your router. Friends then join at your public address, which the
  router shows.

In the lobby your friends type `/play` to see the
[games you opened](lobby.md).

`--listen-public` and `--listen-packs` choose other addresses and ports. If you
already serve the packs yourself with `--pack-base-url`, the second port stays
closed. `--friends` does not work with `--offline-dev`: without account checks
anybody can call themselves by your name.

In Studio, **Settings > Joining** shows the command for your
installation, the addresses and the ports. To close Atoll again, stop it and
start it without `--friends`. If a friend cannot join, see
[My friend cannot join](troubleshooting.md#my-friend-cannot-join).

## Next steps


- [Try a development server](dev-server.md) with a private overlay and tick profiler.
- [Upgrade and go back if needed](upgrades.md#upgrade). Save and check a
  backup before replacing the executable.
- Point an agent at the `mcp` address from `./atoll status` as described in
  [Connect an agent](../architecture/ai.md).
- Install Atoll as a service with the [systemd units](installation.md#install-as-a-systemd-service).
- Decide [who can join](who-can-join.md) before you share the address.
- Read [Troubleshooting](troubleshooting.md) if a step fails.
