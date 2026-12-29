# Run Atoll in containers

The container examples require Docker with Compose on Linux, Atoll's source
and a release archive with its `.sha256` file. **Archive builds are blocked**
pending the [game data review](../launch-checklist.md#before-publishing-binaries).
Use the [source quickstart](quickstart.md) for now. The steps below apply once
archives are available.

## Start the network

1. Put the archive and its `.sha256` file into the folder `target/dist` of the
   source code. `cargo xtask dist` on Linux
   [puts them there](installation.md#build-an-archive-from-source).
2. Go into the folder with the example.

   ```sh
   cd packaging/container
   ```

3. Write the name of your archive into the file `.env`. Compose reads it each
   time.

   ```sh
   echo 'ATOLL_ARCHIVE=atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz' > .env
   ```

4. Create the owner account. The command builds the image first, then asks for
   a password with at least 12 characters.

   ```sh
   docker compose run --rm -it atoll auth bootstrap --data-dir /var/lib/atoll/control
   ```

5. In `compose.yaml`, add this line to the service `atoll`, below
   `network_mode`. Without it, players on other computers get no resource packs.

   ```yaml
       command: ["up", "--data-dir", "/var/lib/atoll/control", "--friends"]
   ```

6. Start Atoll.

   ```sh
   docker compose up --build -d
   ```

7. Read what it reports. It is ready when you see `Atoll is ready`. Press Ctrl-C
   to stop reading. Atoll keeps running.

   ```sh
   docker compose logs -f atoll
   ```

8. Open two ports in your firewall: TCP 25565 for the game and TCP 8081 for the
   resource packs. Nothing else answers on them.
9. [Open Studio](installation.md#open-studio) and decide [who can
   join](who-can-join.md).
10. Connect Minecraft to the address of the server.

If you forget the password of the owner, choose a new one while Atoll is
stopped:

```sh
docker compose stop atoll
docker compose run --rm -it atoll auth reset-password owner --data-dir /var/lib/atoll/control
docker compose up -d
```

If the archive is in another folder, add a line `ATOLL_DIST=` with that folder
to `.env`.

## Where your data is

The network is in the volume `atoll-data`. `docker compose down` keeps it.
`docker compose down --volumes` deletes it, and with it your network.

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

3. Run `docker compose up -d`. This disconnects all players.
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

To test registration with the parts running separately, follow these steps.

1. Put `node.toml`, `proxy.toml` and the folder `tls` next to `compose.yaml`.
   The files in `tls` are called `fullchain.pem` and `privkey.pem`.
2. Create the owner account. This network has its own data.

   ```sh
   docker compose --profile split run --rm -it control auth bootstrap --data-dir /var/lib/atoll/control
   ```

3. Add both secrets of the machine to `.env`, as `ATOLL_NODE_TOKEN` and
   `ATOLL_ENROLLMENT_TOKEN`. After the machine has checked in, remove the second
   one.
4. Start the parts.

   ```sh
   docker compose --profile split up --build control node proxy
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
