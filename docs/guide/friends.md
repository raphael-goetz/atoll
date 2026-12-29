# Let your friends in

At the end, your friends play on the Atoll that runs on your computer. You need
[Atoll on your computer](quickstart.md), and for friends outside your home the
password of your router.

Atoll opens two ports of your computer. Studio and everything else stay closed.

| Port | What answers there |
|---|---|
| TCP 25565 | The game |
| TCP 8081 | The resource packs that you published, and nothing else |

**Strangers can find an open server.** First choose [who can
join](who-can-join.md). Each player needs their own Minecraft account.

## Friends in your home

1. If you use other options, first copy **Command to open** from **Settings**,
   **Joining**, **Let friends join** in Studio. Press Ctrl-C in the terminal
   of Atoll and wait until it has ended.
2. Start it again.

   ```sh
   ./atoll up --friends
   ```

   If you copied a command, use it instead.
3. Give your friends the address that ends with `in your home network`, for
   example `192.168.1.20`.

## Friends from elsewhere

1. Do the steps above.
2. In your router, give this computer an address that does not change.
3. In your router, forward the TCP ports 25565 and 8081 to this computer. The
   router then lets anybody on the internet reach these two ports, and no
   others.
4. Look up your public address in the router and give it to your friends.

In the lobby, your friends type `/play` to see [your open games](lobby.md).

## Close it again

1. While Atoll is running, open **Settings**, **Joining**, **Let friends join**
   in Studio and copy **Command to close**.
2. Stop Atoll with Ctrl-C. Remove the router forwards and firewall exceptions
   you added for the game and packs, including any custom ports.
3. Restart with the copied command. Use `./atoll` if you run the program
   from its folder. From source, replace `atoll up` with
   `cargo run --locked -p atoll -- up`.
4. Check that Studio says **Only this computer can join**.

**Removing `--friends` alone can leave the game open.** If editing your own
command, also remove `--listen-packs` and any public `--listen-public` address.
The default is `127.0.0.1:25565`. To keep a custom port, use a loopback
address such as `--listen-public 127.0.0.1:25570`.

For systemd, clear `ATOLL_UP_ARGS=` in `/etc/atoll/atoll.env` and restart
the service. For [Compose](containers.md#start-the-network), run `up`
without `friends.yaml`. Remove the same firewall and router rules in both cases.

To keep it open but let nobody else in for a while, use [Only the
team](who-can-join.md#close-for-a-while).

<a id="my-friend-cannot-join"></a>
## If a friend cannot join

Check these in order.

1. **Your friend reads that the network is private or closed.** Invite their
   Minecraft name under **Settings**, **Joining**, or [let everyone
   in](who-can-join.md).
2. **Atoll is not open.** Its start message must name an address
   `in your home network`. If it does not, start it with `--friends`.
3. **The firewall of your computer blocks it.** Try the address from another
   computer in your home. If that fails, allow incoming connections for `atoll`,
   or for the two TCP ports. On macOS, this is in System Settings under Network,
   Firewall.
4. **The router does not forward the ports.** Compare the address of your
   computer in the router with the one that Atoll shows.
5. **You tested it from your home.** Your own public address often does not work
   from inside. Let a friend outside try.
6. **Your provider shares one address between customers.** Compare the address
   that the router shows with the one that a website shows for you. If they
   differ, or if yours starts with `100.64` to `100.127`, forwarding cannot
   work. Ask the provider for a public IPv4 address.

If a friend is disconnected with a message about the resource pack, port 8081 is
closed. If Minecraft refuses the account, your friend has to sign in to the
launcher again.

## Other ports

`--listen-public` and `--listen-packs` choose other addresses and ports:

```sh
./atoll up --friends --listen-public 0.0.0.0:25570 --listen-packs 0.0.0.0:8082
```

Forward the ports that you chose. If you serve the packs [from another
address](../architecture/pack-hosting.md#remote-clients) with `--pack-base-url`,
the second port stays closed.

`--friends` does not work together with `--offline-dev`. Without the check of
accounts, anybody can call themselves by your name.

On a server with systemd, set `ATOLL_UP_ARGS=--friends` as in [Install Atoll on
a server](installation.md#open-the-systemd-service-to-players).
