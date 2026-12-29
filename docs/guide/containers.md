# Run Atoll in containers

At the end, Atoll runs in a container on your Linux server and players can
join. You need Docker with Compose, a Linux archive with its `.sha256`
file, and the source code of Atoll. There are no finished images to download
yet, so you build one.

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

4. Create the owner account. The command builds the image first, then asks for
   a password with at least 12 characters.

   ```sh
   docker compose --env-file "$settings" run --build --rm atoll auth bootstrap --data-dir /var/lib/atoll/control
   ```

5. Start Atoll on loopback. Keep the game and pack ports closed in the firewall.
   If you used an earlier example, remove any `command` override for `atoll`.

   ```sh
   docker compose --env-file "$settings" up -d atoll
   ```

6. Read what it reports. It is ready when you see `Atoll is ready`. Press Ctrl-C
   to stop reading. Atoll keeps running.

   ```sh
   docker compose --env-file "$settings" logs -f atoll
   ```

7. Check that Minecraft shows `127.0.0.1:25565` with the Java version.
   [Open Studio](installation.md#open-studio) and save [who can join](who-can-join.md).
   The default lets everyone in unless banned. For a private game choose
   **Only people I invite** and add your players.
8. When ready, restart with the extra file. It sets `--friends` for both
   the game and the resource packs. Studio stays on loopback.

   ```sh
   docker compose --env-file "$settings" -f compose.yaml -f friends.yaml up -d atoll
   ```

9. Check the latest start in the logs for TCP ports 25565 and 8081. Now allow
   those ports in the host and provider firewalls for your players. Leave
   Studio's port 8080 closed. Connect Minecraft to the server address.

Use the same two `-f` options for later `up` commands to keep remote play on.
To close it, remove the firewall rules and repeat step 5 without the extra file.

If you forget the password of the owner, choose a new one while Atoll is
stopped:

```sh
docker compose --env-file "$settings" stop atoll
docker compose --env-file "$settings" run --rm atoll auth reset-password owner --data-dir /var/lib/atoll/control
docker compose --env-file "$settings" up -d
```

If the archive is in another folder, add a line `ATOLL_DIST=` with that folder
to `"$settings"`. Docker sees that whole folder, so keep only archives and
checksums there.

## Where your data is

The network is in the volume `atoll-data`. `docker compose --env-file "$settings" down`
keeps it. Adding `--volumes` deletes it, and with it your network.

**Backups in the usual folder are in the same volume and go with it.** Put them
on another disk:

1. Create a folder on that disk and give it to the user of the container.

   ```sh
   install -d -m 0700 -o 65532 -g 65532 /srv/atoll-backups
   ```

2. In `compose.yaml`, add a line under `volumes:` of the service `atoll`:

   ```yaml
       - /srv/atoll-backups:/var/lib/atoll/backups
   ```

3. Run `docker compose --env-file "$settings" up -d`. This disconnects all players.
4. [Set up backups](backups.md) with the folder `/var/lib/atoll/backups`. The
   container can write to no other folder.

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

To test registration with the parts running separately, use the private
settings file from step 3 above. These permissions assume Linux Docker without
user remapping.

1. Prepare the two settings files, certificate chain and key in a private
   folder outside the checkout. From that folder, install them for the
   container user. Compose mounts the settings and TLS secrets read-only.

   ```sh
   sudo install -d -m 0700 /etc/atoll/container /etc/atoll/container/tls
   sudo install -o 65532 -g 65532 -m 0400 node.toml proxy.toml /etc/atoll/container/
   sudo install -o 65532 -g 65532 -m 0400 fullchain.pem privkey.pem /etc/atoll/container/tls/
   ```

   Return to `packaging/container`. The control certificate must be trusted by
   the node and cover `control` as well as `localhost`.
2. Create the owner account. This network has its own data.

   ```sh
   docker compose --env-file "$settings" --profile split run --build --rm control auth bootstrap --data-dir /var/lib/atoll/control
   ```

3. In a private editor, add `ATOLL_NODE_TOKEN` and `ATOLL_ENROLLMENT_TOKEN`
   to `"$settings"`, one `NAME=value` per line. Anyone with Docker access
   can read the node environment. Keep Compose configuration output private.
4. Start the parts. The standalone proxy has its own settings and data.
   Compose publishes it only on the host's loopback address.

   ```sh
   docker compose --env-file "$settings" --profile split up --build -d control node proxy
   ```

5. After activation, remove `ATOLL_ENROLLMENT_TOKEN` from the file and
   recreate the node to clear the old environment.

   ```sh
   docker compose --env-file "$settings" --profile split up -d --force-recreate --no-deps node
   ```

[Provision a host](../../crates/atoll-node/README.md#provision-a-host) and the
[proxy settings](../../crates/atoll-proxy/README.md#configuration) say what goes
into the files.

To build one image without Compose, run this in the folder of the source code:

```sh
docker build -f packaging/container/up.Dockerfile \
  --build-context dist=target/dist \
  --build-arg ARCHIVE=atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz \
  -t atoll-up packaging/container
```

Each build checks the archive against its `.sha256` file. The containers run
without root rights. With Compose they also cannot write outside
`/var/lib/atoll` and `/tmp`, and have no extra capabilities.
