# Use Atoll in a terminal

You'll sign in, find your network and check which address players can use.
An operation is a named task, such as looking up the network's address.

**You need** [Atoll running](quickstart.md) and a Studio sign-in. In an
unpacked archive, replace `atoll` with `./atoll`.

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

## Sign in and run an operation

1. Open a second terminal and sign in. Type your sign-in name or press
   Enter for `owner`. Pass `--handle` and your name to skip this question.
   When you pipe a password, the name defaults to `owner`.

   ```sh
   atoll auth login
   ```

2. Check the server in the prompt before entering your password. Nothing
   appears while you type. If Studio gave you a temporary password, choose
   your own in Studio first.
3. Find your network by name and copy its ID starting with `net_`.

   ```sh
   atoll ops call network.directory
   ```

4. Replace `<id>` with that ID, keeping the quotes. This selects the network
   for the command, also called its scope.

   ```sh
   atoll ops call network.join --scope '{"network":"<id>"}'
   ```

**It worked if the reply shows who can join under `access`.** Look for the
port and the exact hostnames of games and other routes under `hosts`.
If Atoll has no known proxy, the address can be missing. Only people with
`network.write` see private addresses and the commands for friends.

When a command takes a `network_id` at the top level of its input,
`atoll ops call` uses that network as its scope. An explicit `--scope`
always wins. For example, to list the servers in your network, run

```sh
atoll ops call group.list --input '{"network_id":"<id>"}'
```

## Find other commands

1. List your operations. Without a scope, commands that need a network are
   missing from this list.

   ```sh
   atoll ops list --scope '{"network":"<id>"}'
   ```

2. For a change, add `--review` to the call. Check what will happen before
   typing `apply`.
3. When you're done, run `atoll auth logout`. Otherwise the saved sign-in
   expires after 30 minutes without use or 12 hours in total.

## See what runs

On the computer running Atoll, use

```sh
atoll status
```

You need permission to read the data folder. No sign-in is needed. Look for
`ready` set to `true`. The output also lists addresses, process IDs and the
lobby. `mcp` is for [agents](../architecture/ai.md). Add `--json` for a program.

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

At sign-in Atoll checks `--server` first, then `ATOLL_SERVER`, the server
saved from your last sign-in, and finally `http://127.0.0.1:8080`.

## Start without a person at the terminal

The first `atoll up` asks for the password of the owner only in an interactive
terminal without `--json`. For a service or a script, create the owner before the first start:

```sh
atoll auth bootstrap
```

It asks at a hidden prompt. A script gives the password as one line on standard
input, for example from a file that only it can read. Never write a password
into the command itself. Other programs on the computer can see it.

Atoll must be stopped for this. Only one program can use its folder at a time.

## Test without Minecraft accounts

`atoll up --offline-dev` does not ask Mojang who a player is. Anybody can use
any name, so it accepts only players on this computer. [Test bots](test-bots.md)
need it.

## Next

- [Try test bots](test-bots.md) adds two players to a local test network.
- [Troubleshooting](troubleshooting.md) helps with sign-in and port errors.
- [Connect an agent](../architecture/ai.md) explains how another client uses the same operations.
