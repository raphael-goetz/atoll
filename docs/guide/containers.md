# Run Atoll in containers

At the end, Atoll runs in a container on your Linux server and players can
join. You need Docker with Compose, a Linux release archive with its `.sha256`
file, and the source code of Atoll. There are no finished images to download
yet, so you build one.

## Start the network

1. Put the archive and its `.sha256` file into the folder `target/dist` of the
   source code. `cargo xtask dist` on Linux
   [puts them there](installation.md#build-an-archive-from-source).
2. Go into the folder with the example.

   ```sh
   cd packaging/container
   ```

3. Name your archive.

   ```sh
   export ATOLL_ARCHIVE=atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz
   ```

4. Create the owner account. The command builds the image first, then asks for
   a password with at least 12 characters.

   ```sh
   docker compose run --rm -it atoll auth bootstrap --data-dir /var/lib/atoll/control
   ```

5. Start Atoll.

   ```sh
   docker compose up --build -d
   ```

6. Read what it reports. It is ready when you see `Atoll is ready`.

   ```sh
   docker compose logs -f atoll
   ```

7. Open TCP port 25565 in your firewall and connect Minecraft to the address of
   the server.
8. [Open Studio](installation.md#open-studio).

If the archive is in another folder, set `ATOLL_DIST` to that folder in step 3
as well.

## Where your data is

The network is in the volume `atoll-data`. `docker compose down` keeps it.
`docker compose down --volumes` deletes it, and with it your network.
[Set up backups](upgrades.md#back-up) before you need them.

## One container per part

The folder `packaging/container` has one Dockerfile for each part of Atoll:

| File | Starts | It needs |
|---|---|---|
| `up.Dockerfile` | Everything, with `atoll up` | The network of the host, because Studio listens only on the machine itself |
| `control.Dockerfile` | Studio and the API, with `atoll api serve` | A TLS certificate and key as the secrets `tls-cert` and `tls-key` |
| `node.Dockerfile` | Game servers, with `atoll node run` | The tokens of the machine, its `node.toml` and open ports for its servers |
| `proxy.Dockerfile` | The proxy that players join, `atoll-proxy` | Its settings at `/etc/atoll/proxy.toml` |

To run the parts separately, put `node.toml`, `proxy.toml` and the folder
`tls` next to `compose.yaml`, then run this:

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
without root rights, cannot write outside `/var/lib/atoll` and `/tmp`, and have
no extra capabilities.
