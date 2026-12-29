# Use Atoll in a terminal

At the end, you can run every operation of Atoll from the command line. You need
an Atoll that runs, and a sign-in. In the folder of the archive, write `./atoll`
in place of `atoll`.

## Sign in and run an operation

1. Sign in. The command asks for the password and does not show it.

   ```sh
   atoll auth login
   ```

   It signs in as `owner`. For another name, add `--handle` and the name.
2. Look at what you can do.

   ```sh
   atoll ops list
   ```

3. Run one.

   ```sh
   atoll ops call network.list
   ```

Later commands use this sign-in. It is saved for your user only. It ends with
`atoll auth logout`, after 30 minutes without use or after 12 hours.

An operation inside a network needs `--scope '{"network":"<id>"}'`.
`network.list` shows the ID. If an operation changes something, add `--review`:
you read what will happen and then type `apply`.

## See what runs

```sh
atoll status
```

This needs no sign-in, but the right to read the folder with the data. It shows
the addresses, the process IDs and the lobby. The lobby is ready when its
`phase` is `ready`. `mcp` is the address for [agents](../architecture/ai.md).
Add `--json` for a program.

`network.join` shows the port for players, the names of your games and who may
join. The private address appears only for people who may change the network.

## Use another folder

Atoll keeps its data in `~/.atoll/control`. For another folder, add `--data-dir`
with its path to each of these commands: `atoll up`, `atoll status`,
`atoll auth bootstrap` and `atoll auth reset-password`.

## Use other ports

| Port | For | Add to `atoll up` |
|---|---|---|
| 8080 | Studio | `--listen-api 127.0.0.1:8090` |
| 25565 | Players on this computer | `--listen-public 127.0.0.1:25566` |

For friends on other computers, see [other ports](friends.md#other-ports).

With another port for Studio, sign in with its address:

```sh
atoll auth login --server http://127.0.0.1:8090
```

## Start without a person at the terminal

The first `atoll up` asks for the password of the owner only in a terminal. For
a service or a script, create the owner before the first start:

```sh
atoll auth bootstrap
```

It asks at a hidden prompt. A script gives the password as one line on standard
input, for example from a file that only it can read. Never write a password
into the command itself: other programs on the computer can see it.

Atoll must be stopped for this. Only one program can use its folder at a time.

## Test without Minecraft accounts

`atoll up --offline-dev` does not ask Mojang who a player is. Anybody can use
any name, so it accepts only players on this computer. [Test bots](test-bots.md)
need it.
