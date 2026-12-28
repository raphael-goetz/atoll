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

2. Create the owner account once, while Atoll is stopped. Enter at least 12
   characters (at most 1024 bytes) at the hidden password prompt and confirm
   the password. The command prints the new
   `account_id`. To script it, pipe the password as one line on stdin.

   ```sh
   ./atoll auth bootstrap
   ```

3. Start the network.

   ```sh
   ./atoll up
   ```

   It logs the node and lobby start as JSON lines. After a few seconds it
   prints

   ```text
   Atoll is ready. The local node, proxy and limbo are running.
   Open Studio at http://127.0.0.1:8080/ and sign in. MCP is at http://127.0.0.1:8080/v1/mcp.
   Connect with Minecraft Java 26.4.1 at 127.0.0.1:25565.
   ```

4. Open a second terminal in the **same unpacked folder**. Show the live
   endpoints, process IDs and the lobby.

   ```sh
   ./atoll status
   ```

   Once the lobby has started, the output lists the lobby instance with
   `"phase": "ready"` and reports `ready` as `true`. Add `--json` for
   machine-readable output.

5. Open [Studio](http://127.0.0.1:8080/) and sign in as `owner`. Connect a
   Minecraft Java 26.4.1 client to `localhost:25565`. **Home** shows the
   lobby and its player count. With `network.read`, the `network.join`
   operation in your network shows the Java port and game hosts. It shows the
   private address the proxy listens on only with `network.write`.
   A loopback address works only on the computer running Atoll.

   A fresh lobby is an empty world with a stone platform of 9 by 9 blocks at
   the spawn. Players who step off it are put back on it. A lobby that Atoll
   deploys cannot bring a map yet. A server that you start yourself can, and
   then has no platform, see
   [Serving a lobby](../architecture/distros.md#serving-a-lobby).

6. To use the command line, sign in once. The password prompt stays hidden and
   the session is saved for your user only. Later commands use this host until
   `./atoll auth logout`, or until the session ends after 30 minutes without
   use or 12 hours in total.

   ```sh
   ./atoll auth login
   ./atoll system info
   ./atoll ops list
   ```

7. On **Home**, choose **Set up backups**. Enter a folder on another disk,
   save the recovery key and start. Keep two copies of the key somewhere else
   than this computer. You need it to [restore the network](upgrades.md#restore).
   Without a browser, [use the terminal](upgrades.md#set-up-backups-in-a-terminal).

8. To let somebody help you, open **Settings → Team** and choose **Invite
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

9. Press Ctrl-C in the first terminal. Atoll drains the lobby and stops.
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

Next steps:

- [Try a development server](dev-server.md) with a private overlay and tick profiler.
- [Upgrade and go back if needed](upgrades.md#upgrade). Save and check a
  backup before replacing the executable.
- Point an agent at the printed MCP address as described in
  [Connect an agent](../architecture/ai.md).
- Install Atoll as a service with the [systemd units](installation.md#install-as-a-systemd-service).
- Decide [who can join](who-can-join.md) before you share the address.
- Read [Troubleshooting](troubleshooting.md) if a step fails.
