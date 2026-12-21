# Quickstart

These steps take a release archive to a running network with a lobby, the
proxy with limbo, Studio and MCP on one machine. They need no database,
container runtime or account other than a Minecraft Java account for playing.
Replace the archive name with the one for your platform from
[Installation](installation.md#platforms).

1. Verify and unpack the archive. On macOS use `shasum -a 256 -c` instead of
   `sha256sum -c`.

   ```sh
   sha256sum -c atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz.sha256
   tar -xzf atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz
   cd atoll-0.0.0-x86_64-unknown-linux-gnu
   ```

2. Create the owner account once, while Atoll is stopped. Enter a password at
   the hidden prompt and confirm it.

   ```sh
   ./atoll auth bootstrap
   ```

3. Start the network.

   ```sh
   ./atoll up
   ```

   After a few seconds it prints `Atoll is ready. The local node, proxy and
   limbo are running.`, followed by the Studio, MCP and Java addresses.

4. In a second terminal, show the live endpoints, process IDs and the lobby.

   ```sh
   ./atoll status
   ```

5. Open [Studio](http://127.0.0.1:8080/) and sign in as `owner`. Connect a
   Minecraft Java 26.4.1 client to `localhost:25565`. **Overview** shows the
   lobby and its player count.

6. Press Ctrl-C in the first terminal. Atoll drains the lobby and stops.
   Starting it again reuses the network, its keys and the saved lobby target.

Atoll keeps its data in `~/.atoll/control`. Pass the same `--data-dir DIR` to
`auth bootstrap`, `up` and `status` to use another directory. If port 8080 or
25565 is taken, add `--listen-api 127.0.0.1:PORT` or
`--listen-public 127.0.0.1:PORT` to `atoll up`. For isolated tests on one
machine, `atoll up --offline-dev` skips Mojang account verification and
accepts only loopback players.

Next steps:

- Point an agent at the printed MCP address as described in
  [Connect an agent](../architecture/ai.md).
- Install Atoll as a service with the [systemd units](installation.md#install-as-a-systemd-service).
- Read [Troubleshooting](troubleshooting.md) if a step fails.
