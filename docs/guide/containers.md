# Run Atoll in containers

You'll build an image and run Atoll in one Linux container. Players can
connect once you've set the joining rules and opened the game ports.

**You need** Docker with Compose, Atoll's source code and a personal Linux
archive with its `.sha256` file. Run these commands on the Linux host.

## Start the network

1. Put the archive and its `.sha256` file into the folder `target/dist` of the
   source code. `cargo xtask dist` on Linux
   [puts them there](installation.md#build-an-archive-from-source). It works
   with local changes. Keep this archive and the images you build from it
   on your own machines. They contain Minecraft data outside Atoll's license.
2. Go into the folder with the example.

   ```sh
   cd packaging/container
   ```

3. Keep settings **outside the checkout and the archive folder**. On the first
   install, create a private file with the name of your archive.

   ```sh
   settings="$HOME/.config/atoll/compose.env"
   install -d -m 0700 "$HOME/.config/atoll"
   (umask 077 && set -C && echo 'ATOLL_ARCHIVE=atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz' > "$settings")
   ```

   In a new terminal, set `settings` again with the first line. If you have an
   old `.env`, move it out of the checkout and restrict it to mode `0600`.
   Replace credentials and keys that entered a commit or build context.

   If the archive is elsewhere, add `ATOLL_DIST=` with its folder to
   `"$settings"`. Docker sees that whole folder, so keep only archives
   and checksums there.

4. Create the owner account. The command builds the image first, then asks for
   a password with at least 12 characters.

   ```sh
   docker compose --env-file "$settings" run --build --rm atoll auth bootstrap --data-dir /var/lib/atoll/control
   ```

5. Start Atoll for this machine only. Keep the game and pack ports closed in the firewall.
   If you used an earlier example, remove any `command` override for `atoll`.

   ```sh
   docker compose --env-file "$settings" up -d atoll
   ```

6. Read what it reports. It is ready when you see `Atoll is ready`. Press Ctrl-C
   to stop reading. Atoll keeps running.

   ```sh
   docker compose --env-file "$settings" logs -f atoll
   ```

7. Check the Minecraft line in the log for `127.0.0.1:25565` and the Java
   version. You can't join from another machine at this point.
8. [Open Studio](installation.md#open-studio) and save [who can join](who-can-join.md).
   The default lets everyone in unless banned. For a private game choose
   **Only people I invite** and add your players.
9. [Set up chat rules](moderation.md#before-you-invite-players).
10. When ready, restart with the extra file. It sets `--friends` for both
   the game and the resource packs. Studio stays on loopback.

   ```sh
   docker compose --env-file "$settings" -f compose.yaml -f friends.yaml up -d atoll
   ```

11. Check the latest start in the logs for TCP ports 25565 and 8081.
12. Allow those ports in the host and provider firewalls. Keep 8080 closed.
13. Join the server address with Minecraft Java Edition 26.4.1.

**It worked if you reach the lobby from another computer.** If you can
only join locally, check that you included `friends.yaml` when starting.

Use the same two `-f` options for later `up` commands to keep remote play on.
To close it, remove the firewall rules and repeat step 5 without the extra file.

## Reset the owner's password

Stopping Atoll disconnects players. Run one line at a time in
`packaging/container`. Use the same Compose files you used to start it.
Wait for the password reset to finish before starting Atoll again.

**For friends**, keep both files on every line.

```sh
docker compose --env-file "$settings" -f compose.yaml -f friends.yaml stop atoll
docker compose --env-file "$settings" -f compose.yaml -f friends.yaml run --rm atoll auth reset-password owner --data-dir /var/lib/atoll/control
docker compose --env-file "$settings" -f compose.yaml -f friends.yaml up -d atoll
```

**For this machine only**, use just `compose.yaml`.

```sh
docker compose --env-file "$settings" -f compose.yaml stop atoll
docker compose --env-file "$settings" -f compose.yaml run --rm atoll auth reset-password owner --data-dir /var/lib/atoll/control
docker compose --env-file "$settings" -f compose.yaml up -d atoll
```

Sign in to Studio as `owner` with the new password.

## Where your data is

The network is in the volume `atoll-data`. `docker compose --env-file "$settings" down`
keeps it. Adding `--volumes` deletes it, and with it your network.

> **Careful.** Removing the volume also deletes backups stored inside it.
> Put backups on another disk before you need to replace a volume.

1. Create a folder on that disk and give it to the user of the container.

   ```sh
   sudo install -d -m 0700 -o 65532 -g 65532 /srv/atoll-backups
   ```

2. In `compose.yaml`, find the `atoll` service. Keep the existing volume
   and add the backup folder beneath it. The two entries should line up.

   ```yaml
       volumes:
         - atoll-data:/var/lib/atoll
         - /srv/atoll-backups:/var/lib/atoll/backups
   ```

3. Recreate the container to mount the disk. This disconnects players.
   Run **only the command matching your setup**.

   For friends, keep both files.

   ```sh
   docker compose --env-file "$settings" -f compose.yaml -f friends.yaml up -d atoll
   ```

   For this machine only, keep just the base file.

   ```sh
   docker compose --env-file "$settings" -f compose.yaml up -d atoll
   ```

4. [Set up backups](backups.md) with `/var/lib/atoll/backups`. That's the
   path inside the container. Check that the files appear on the other disk.

## One container per part

**The split setup is experimental.** A separate node can enroll, but no
operation publishes its server executable and configuration. Servers assigned
to it fail to start. Use the all-in-one setup for games. These Dockerfiles
package Atoll processes. They do not add a container or Kubernetes scheduler.

The folder `packaging/container` has one Dockerfile for each part of Atoll:

| File | Starts | It needs |
|---|---|---|
| `up.Dockerfile` | Everything, with `atoll up` | The network of the host, because Studio listens only on the machine itself |
| `control.Dockerfile` | Studio and the API, with `atoll api serve` | A TLS certificate and key as the secrets `tls-cert` and `tls-key` |
| `node.Dockerfile` | The experimental node agent, with `atoll node run` | The tokens of the machine and its `node.toml` |
| `proxy.Dockerfile` | The proxy that players join, `atoll-proxy` | Its settings at `/etc/atoll/proxy.toml` |

Use the private settings file from [Start the network](#start-the-network).
These permissions assume Linux Docker without user remapping. Stop the
all-in-one container if it is using port 25565. The split setup has its
own data and owner account.

### Start control first

1. Prepare a TLS certificate chain and key in a private folder outside
   the checkout. The certificate must cover `control` and `localhost`.
   Both the node and the computer used to sign in must trust it.
2. From that folder, install the files for the container user.

   ```sh
   sudo install -d -m 0700 /etc/atoll/container /etc/atoll/container/tls
   sudo install -o 65532 -g 65532 -m 0400 fullchain.pem privkey.pem /etc/atoll/container/tls/
   ```

3. Return to `packaging/container`. Create the owner once, before the
   first start.

   ```sh
   docker compose --env-file "$settings" --profile split run --build --rm control auth bootstrap --data-dir /var/lib/atoll/control
   ```

4. Start only the control service.

   ```sh
   docker compose --env-file "$settings" --profile split up -d control
   ```

5. On the host, sign in as `owner` at `https://localhost:8443`. Wait until
   you can sign in before continuing.

### Register the node

1. Use [the control operations](../../crates/atoll-control/README.md#operations)
   to create a network with `network.create` and an environment such as
   `dev` with `environment.create`.
2. Follow [Provision a host](../../crates/atoll-node/README.md#provision-a-host)
   to create two node tokens with `token.create`. One is for enrollment
   and one is for ongoing use.
3. Run `node.register` with the two token IDs. Keep the secret values
   out of the registration.
4. Save `node.toml` in your private folder. Use the network ID, the new
   node ID and the same environment as in the registration.
5. In a private editor, put the regular secret in `ATOLL_NODE_TOKEN` and
   the enrollment secret in `ATOLL_ENROLLMENT_TOKEN` in `"$settings"`.
   Use one `NAME=value` per line. Anyone with Docker access can read
   the node environment. Keep Compose configuration output private.

### Create the proxy key once

1. In the private folder, create `proxy.toml`. This [proxy configuration](../../crates/atoll-proxy/README.md#configuration)
   listens inside the container and stores the key on its data volume.
   Compose exposes the game port only on the host's loopback address.

   ```toml
   [proxy]
   listen = "0.0.0.0:25565"
   online_mode = true
   secret_file = "/var/lib/atoll/proxy/forwarding.secret"
   ```

2. Install both settings files. Compose mounts them read-only.

   ```sh
   sudo install -o 65532 -g 65532 -m 0400 node.toml proxy.toml /etc/atoll/container/
   ```

3. Return to `packaging/container`. Generate the key once on the
   `proxy-data` volume. Skip this step if the key already exists.
   The command refuses to overwrite a key.

   ```sh
   docker compose --env-file "$settings" --profile split run --build --rm proxy --config /etc/atoll/proxy.toml --generate-secret
   ```

### Start the node and proxy

1. Leave control running and start the other two services.

   ```sh
   docker compose --env-file "$settings" --profile split up --build -d node proxy
   ```

2. Check the registered node with `node.list`. After enrollment,
   `enrollment_id` changes to `null`. Only then remove
   `ATOLL_ENROLLMENT_TOKEN` from the settings file.
3. Recreate just the node to clear the old environment.

   ```sh
   docker compose --env-file "$settings" --profile split up -d --force-recreate --no-deps node
   ```

This checks registration. The standalone proxy above has no game server
to send players to. For a playable lobby, use [the all-in-one container](#start-the-network).

## Build a single image

Run this in the folder of the source code.

```sh
docker build -f packaging/container/up.Dockerfile \
  --build-context dist=target/dist \
  --build-arg ARCHIVE=atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz \
  -t atoll-up packaging/container
```

Each build checks the archive against its `.sha256` file. The containers run
without root rights. With Compose they also cannot write outside
`/var/lib/atoll` and `/tmp`, and have no extra capabilities.

## Next

- [Set up backups](backups.md) saves the network to the mounted disk.
- [Troubleshooting](troubleshooting.md) helps with ports and startup failures.
