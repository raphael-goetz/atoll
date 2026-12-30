# Let your friends in

Your friends can join from another computer. Studio stays private on yours.

For friends on a phone, tablet or Windows Bedrock Edition,
[turn on Bedrock](let-bedrock-players-join.md). The steps below are for Java.

**You need** [a working lobby](quickstart.md) and a Minecraft Java Edition
26.4.1 account for each player. For friends outside your home, you'll also
need permission to change your router settings.

> **Careful.** Strangers can find an open server. [Choose who can join](who-can-join.md)
> and [set up chat rules](moderation.md#before-you-invite-players) first.

## Friends in your home

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.
In an unpacked archive, use `./atoll` in place of `atoll`.

1. In Studio, open **Settings** → **Joining** → **Let friends join**.
2. Copy **Command to open** if you use custom settings. It keeps those options.
3. Press Ctrl-C in Atoll's terminal and wait for it to stop.
4. Restart with the copied command. If you followed the source quickstart
   and kept the default settings, run

   ```sh
   cargo run --locked -p atoll -- up --friends
   ```

   From an unpacked archive, run `./atoll up --friends`.

5. Share the address marked `in your home network`, for example `192.168.1.20`.
   It's also under **Address at home** in Studio.
6. Ask a friend on the same network to enter it in **Multiplayer** → **Direct Connection**.

**It worked if your friend appears in the lobby.** They can type `/play` to see open games.

## Friends from elsewhere

1. Do the steps above.
2. In your router, give this computer an address that does not change.
3. Forward TCP port 25565 to this computer for the game.
4. Forward TCP port 8081 for resource packs unless you [host them elsewhere](#other-ports).
   Leave Studio's port 8080 private.
5. Share your router's public address with a friend outside your home.

Port forwarding tells the router which computer should receive a connection
from the internet. Use the ports Studio lists under **From elsewhere** if you
changed the defaults.

## Close it again

1. While Atoll is running, open **Settings**, **Joining**, **Let friends join**
   in Studio and copy **Command to close**.
2. Stop Atoll with Ctrl-C. Remove the router forwards and firewall exceptions
   you added for the game and packs, including any custom ports.
3. Restart with the copied command, using the same change to the start
   of the command as [when you opened it](#friends-in-your-home).
4. Check that Studio says **Only this computer can join**.

> **Careful.** Removing `--friends` alone can leave the game open. If editing your own
> command, also remove `--listen-packs` and any public `--listen-public` address.
> The default is `127.0.0.1:25565`. To keep a custom port, use a loopback
> address such as `--listen-public 127.0.0.1:25570`.

For systemd, clear `ATOLL_UP_ARGS=` in `/etc/atoll/atoll.env` and restart
the service. For [Compose](containers.md#start-the-network), run `up`
without `friends.yaml`. Remove the same firewall and router rules in both cases.

To keep it open but let nobody else in for a while, use [Only the
team](who-can-join.md#close-for-a-while).

## My friend cannot join

Check these in order.

1. **Your friend reads that the network is private or closed.** Invite their
   Minecraft name under **Settings**, **Joining**, or [let everyone
   in](who-can-join.md).
2. **Atoll is not open.** Check for **Other computers can join**
   under **Joining**. If no home address appears, connect the computer to
   your router and look again.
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
   differ, or the router's address starts with `100.64` to `100.127`, ask your
   provider whether you have a public IPv4 address. A second router can also
   explain a mismatch.

If the game connects but the pack fails, check the pack port and the
[pack address](../architecture/pack-hosting.md#remote-clients). If Minecraft
refuses the account, ask your friend to sign in to the launcher again.

## Other ports

To use port 25570 for Minecraft and 8082 for packs on this computer, run

```sh
atoll up --friends --listen-public 0.0.0.0:25570 --listen-packs 0.0.0.0:8082
```

Forward both ports if friends join from outside your home.

If you [host packs elsewhere](../architecture/pack-hosting.md#remote-clients),
**remove `--listen-packs 0.0.0.0:8082`**. Adding `--pack-base-url` alone
leaves port 8082 open. Replace the example address with your pack host.

```sh
atoll up --friends --listen-public 0.0.0.0:25570 --pack-base-url https://assets.example.org
```

With this command, forward only port 25570. Remove any router or firewall
rule you added for the old pack port.

`--friends` does not work together with `--offline-dev`. Without the check of
accounts, anybody can call themselves by your name.

On a server with systemd, set `ATOLL_UP_ARGS=--friends` as in [Install Atoll on
a server](installation.md#open-the-systemd-service-to-players).

## Next

- [Choose who can join](who-can-join.md) keeps the server private.
- [Name your server](server-list.md) helps friends recognize it.
- [Make a game](make-a-game.md) gives everyone a round to play.
