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

## Add a part

Select your network in Studio and open **Settings → Parts → Add a part**.
Choose the folder containing `part.toml`, or enter a public Git address and
the full commit ID. Check the folder before sending it. Atoll
can receive files the part doesn't use.

From a source checkout you can try the same steps in a terminal. Replace
`<id>` with your network ID. The first command works offline.

```sh
atoll part check examples/parts/beacon-quests
atoll part install examples/parts/beacon-quests --scope '{"network":"<id>"}' --review
atoll part list --scope '{"network":"<id>"}'
atoll part inspect trail.beacon_quests --scope '{"network":"<id>"}'
```

Read what the part adds and which rights it requests. Install any missing
dependencies first. A staff member with those rights must confirm the plan.
Beacon Quests asks for `players.read`, which administrators do not have, so
an owner has to install it. If you lack a right, the plan names it.
The host keeps the checked files, so the folder can go away after upload.
The offline check lists which features the host can run today.

After installation, run `atoll ops list --scope '{"network":"<id>"}'`
again. Use `ops describe` with the operation name and the same scope to
see its fields and required right. A flat input can also have a short
command. For example, `trail.participation` becomes `trail participation`
with `--quest` and the network scope. Use `ops call` for nested inputs or
when a local command already uses that name. Pass the returned
`next_cursor` as `--cursor` with the same arguments.

The list only names operations that your rights allow. Owners and
administrators of the network hold the rights that an installed part
defines, and can give them to others in a role or a token. A token for all
networks cannot carry such a right, so create it for one network. The host
runs the part's service when you call its operation. After the active parts
change, review a fresh plan before applying any change to that network.

To update, use `part update` followed by the installed ID and the new
folder. For either command you can replace the folder with `--git <url>
--commit <commit>`. A separate `--plan` returns an upload handle. For
`--apply`, pass that handle with `--upload` in place of the folder or Git
address. If the installed set changed, make a new plan.

### Update dependent parts together

When you update a part, Atoll checks everything switched on that uses it.
Review the new locks for parts that can keep their files. If one needs
a new version too, choose **Include a dependent part** in Studio or add
`--also <folder>` or `--also-git <url> <commit>` in the terminal.
Repeat for each new folder or commit. For example, to change a library
and the game that uses it together, run

```sh
atoll part update demo.library ./library --also ./game --scope '{"network":"<id>"}' --review
```

Check the source, dependencies and rights of each part. One confirmation
switches the whole group. If a folder includes `part.lock`, check it
against the new versions first. For separate approval, use `--upload` for
the main handle and repeat `--also-upload <handle>` for each handle in
the plan's `together` list, in order. Review each pending Content import
listed in the receipt before publishing it.

### Switch off, remove or customize a part

Use `part disable` and `part enable` with the ID to switch a part off and
on. Entries and progress stay in place. To remove the part, use
`part remove <part-id> --keep-data`. Move or retire entries that still need
it and remove dependent parts first. Use the same scope and review options
for each change. If you install a part with the same ID later, it gets the
progress and payments of the old one. The plan tells you how many there are.

To replace a step, use `part replace <part-id> <recipe> <step> --with <inner>`.
The choice follows those IDs through updates. If the new version no longer
fits, choose another inner recipe or use `--reset` in place of `--with <inner>`
before updating.

### If a part has a problem

`part list` and **Settings → Parts** say what is wrong.

If a part could not finish a delivery, such as a finished round, Atoll
tries again by itself, at least every five minutes and only for the players
who still miss it. Nobody is paid twice, and later events do not wait.
Inspect the rights of the part and check the version you installed. Atoll
gives up a delivery that fails for three days, or the oldest one when more
than 64 wait, or one whose recipe is gone since an update. The part then
shows how many were lost until you update it or press **I have seen this** on
its page in **Settings → Parts**. Atoll keeps trying an alarm of a part until
it works. It gives up an alarm only when its recipe is gone since an update.

If a list left out entries, or players saw paper because Minecraft has no
such item, the log of Atoll names the list and the entry.

If a part does not run, for example because one of its files is damaged,
everything else keeps working except the parts that need it. Restore the
file, update exactly this part or switch it off. You cannot add a part or
update another one until then. If your own version of a recipe is in the way,
**Settings → Parts** has a button on the page of the part that brings back
the original recipes.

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
