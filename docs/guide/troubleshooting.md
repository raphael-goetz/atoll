# Fix common problems

Use the message in the terminal or in Minecraft to find the next check.
Start with the section that matches where you got stuck.

**You need** the exact message and access to the computer running Atoll
for server logs.

1. Copy the message, including any trace ID. This ID identifies one request.
2. Find it under [startup](#startup-and-ports), [sign-in](#sign-in-and-permissions),
   [joining](#joining-and-waiting) or [builds](#builds-and-downloads).
3. Make one change and repeat the step that failed.

**It worked if the original step finishes and the message stays gone.**
For more detail, start with `RUST_LOG=info` before your usual command.
Keep detailed logs private. Add `--json` if a program reads the output.

## Startup and ports

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

| Message or symptom | Cause | Fix |
|---|---|---|
| `Cannot bind Studio and API. Check --listen-api` | Another program uses port 8080. | Start with `--listen-api 127.0.0.1:8090` or another free loopback port. |
| `Cannot bind Java proxy. Check --listen-public` | Another server uses port 25565. | Start with `--listen-public 127.0.0.1:25566` or stop the other server. |
| `--listen-api requires a loopback address` | Studio, the API and MCP are local in all-in-one mode. | Reach them through [an SSH tunnel](installation.md#open-studio), or run `atoll api serve` with TLS for remote access. |
| `--offline-dev requires a loopback Java listener` | Offline mode skips account checks. | Use it only for local tests, without `--listen-public` on another address. |
| `Cannot open port 8081 for resource packs` | Another program uses the port. | Add `--listen-packs 0.0.0.0:8082` or another free port, and forward that one in your router. It opens the resource packs and nothing else. See [Other ports](friends.md#other-ports). |
| `Without account checks anybody can call themselves by your name` | `--friends` and `--offline-dev` were used together. | Leave out `--offline-dev`. |

## Sign-in and permissions

| Message or symptom | Cause | Fix |
|---|---|---|
| `Nobody can sign in to Studio yet` | The folder has no owner. Atoll started without a terminal or with `--json`. | Check `--data-dir` first. For a fresh install, stop Atoll and restart in a terminal without `--json`. For a service, run the printed `atoll auth bootstrap` command while stopped. |
| <a id="i-forgot-my-password"></a>Nobody can sign in, or a password no longer works | It was forgotten, or it came from an invitation and its 7 days are over. | See [If you forgot your password](invite-helpers.md#i-forgot-my-password). |
| My network is missing in Studio | Your account may be missing a role for that network. | Check your sign-in name in the account menu and ask whoever invited you to [check your network access](invite-helpers.md#your-role-is-for-one-network). |
| `Choose your own password first` | You signed in with a password that somebody else made. | Open Studio, sign in and choose your own. Then run `atoll auth login` again. |
| `You are not signed in to …` | No session is saved for this host, or it has ended. | Run `atoll auth login`. A session ends after 30 minutes without use or 12 hours in total. |
| `Staff approval required` | The change needs a staff member to confirm its exact plan. | Follow the next step in the message. Staff can use `atoll ops call <operation> --review`; `atoll ops call plan.list` shows plans that wait for them. |
| `atoll status` says `Atoll is not running in this data directory` | Atoll is stopped or its live status file is unavailable in this folder. | Check that you used the same `--data-dir` as `atoll up`. |
| `Local status changed repeatedly. Try again` | On Linux and macOS, Atoll replaced the status file during all three attempts to read it. | Run `atoll status` again. |
| `Waiting for a game server from an earlier run to exit` | A game server from a crashed run still holds its world. | Follow the printed instructions to end that process. Atoll then continues on its own. |

## Joining and waiting

| Message or symptom | Cause | Fix |
|---|---|---|
| Players see an authentication error | Online mode could not verify the account with Mojang. | Check outbound HTTPS from the host. The proxy denies logins while verification is unavailable. |
| <a id="my-friend-cannot-join"></a>A friend cannot reach your network | Atoll is not open to other computers, or a firewall, the router or the provider is in the way. | Go through [If a friend cannot join](friends.md#my-friend-cannot-join). |
| A friend reads "This network is private" or "This network is closed right now" | Only invited people or only the team can join. | Open **Settings**, **Joining** in Studio and invite the friend's Minecraft name, or let everyone in. See [Who can join](who-can-join.md). |
| A player sees "The connection to the server was interrupted" | No server could take the player, the client timed out or it sent an invalid packet. | Look for `Proxy ends a player's connection` in the log. Check the cause, `step` and server. See [connection logs](#connection-logs). |
| A player sees "The server could not load your saved data" | The server could not read the player's data or finish saving it at logout. | See [A player file cannot be read](#a-player-file-cannot-be-read). |
| A player sees "Your previous session is still closing" | The same player is still connected, or their last save has not finished after ten seconds. The server lets nobody in before that save. | Try again. If it stays, check the disk and the log for a save that hangs. |
| A player waits in an empty world | No server is free or the proxy can't reach the service that assigns places. | Check **Servers** and [connection logs](#connection-logs). The proxy retries automatically. |
| A player tries to join a game and returns to the lobby | The queue may be closed or full. The player might still have another place. | Look for `A queue refused a player, trying the lobby`. Check the queues and active rounds at that time. The line alone doesn't tell you why. |
| Players on other computers get no resource pack, and the log says so at the start | Atoll was opened with `--listen-public` alone. | Start with `--friends` in place of it, or set `--pack-base-url`. |

## Builds and downloads

| Message or symptom | Cause | Fix |
|---|---|---|
| The loader reports a `GLIBC_2.x` version as not found | The Linux host's glibc is older than the archive needs. Check `requirements.glibc` in `manifest.json`. | Compare `ldd --version` with that value. Build on a compatible Linux system or use a host that meets the requirement. |
| macOS refuses to open `atoll` | Atoll's macOS archives are not notarized. | Leave macOS protections on. [Build from source you trust](quickstart.md#start-from-source) or wait for a signed, notarized release whose publisher you can verify independently. |
| "This build carries no game templates" | The program has no embedded templates and can't find them in `target/games`. | Run `cargo xtask games` first and start Atoll in the repository. |
| A source build of `atoll up` asks for `target/studio` | The program needs external Studio files. | Run `cargo xtask studio` first, or pass `--studio-dir`. |

## Connection logs

- `A player was kicked` means a server or a rule ended the visit.
- `A server did not take an arriving player` means the proxy tried a lobby.
- `A write kept the store busy` points to a slow write or a long change.
- `The authority does not answer, a player waits for it` means the proxy
  is waiting for the service that assigns places. It waits up to 60 seconds
  in a waiting room or 20 seconds after losing a server.
- `A waiting player's queue lease expired, checking for a retained place`
  means the proxy is checking whether the player still has a place.

## Masked chat

A message that arrives as `***` matched a `mask` rule of the network's chat
filter. The rule replaces the whole message, for every player.
`chat.config.get` lists the rules and `chat.filter.evaluate` tests a text. A
standalone server has its rules in
[`[server.chat]`](../../crates/atoll-server/README.md#standalone-public-chat)
of its settings file. The profanity filter of a Microsoft
account does not matter: the client reports it, but in Atoll it
[masks nothing](../architecture/chat.md#text-filtering-requested-by-the-client).

## A player file cannot be read

The server refuses a player whose saved data exists but cannot be read, and
leaves the file as it is. Its log has a line with `Cannot read a player data
file` or `Cannot read a player's advancements` and the cause. The line does not
name the player, because logs leave the server. Compare its time with the
player's login.

The world folder of a server under `atoll up` is
`node/<environment>/instances/<instance>/data/world` in the data directory.
`instance.list` shows the instance. A standalone server has it in its own
`world` folder. In a managed instance, `data/usercache.json` can help match a name to
a UUID, the account's identifier. It only holds up to 1,000 recent profiles. The files in the world folder are `players/data/<uuid>.dat` and
`players/advancements/<uuid>.json`.

If the log said `Failed to save player on disconnect` when the player left,
the server exhausted its retries. It refuses that player until restart and
reports a failed checkpoint. Fix the storage problem and check the saved inventory
before reopening the server. A restart can load an older inventory and
cannot recover changes that never reached disk.

For a read error, fix the permission or disk problem and retry without a
restart. Two entries for the same inventory or ender chest slot also count
as damage, even if they use different numbers for the same equipment slot.
If the file is damaged, work in this order:

1. **Save a good copy first, while the server still runs.** A world keeps only
   its two newest checkpoints, and stopping the server writes another one. Look
   for the file in `.atoll/checkpoints/*/players/` in the world folder, or in a
   backup. Copy it to a private folder outside the world. A checkpoint that is
   newer than the damage holds the damaged file. `gzip -t <file>` finds a
   `.dat` file that was cut off, but not every other damage.
2. Stop the server, unless it is down already. Under `atoll up`, note the
   `replicas` of its group, apply `group.scale` with `replicas` 0 and wait until
   `instance.list` shows that it has exited. This stops every server of the
   group. After `instance.stop` alone, the group can start the server again.
3. Move the damaged file out of the world folder and put the good copy in its
   place, with the same name, owner and permissions.
4. Start the server, or set `replicas` back, and let the player join. Then
   delete both copies outside the world. Erasure requests do not reach them.

Without a good copy, leave out the second half of step 3. The player then
starts with an empty inventory, or without advancements.

- **A world on top of a published one:** put the good copy into the server's
  own world folder, also if the log line says `layer="base"`. Never change the
  published world: the server then refuses to start with `overlay belongs to
  another base`. If you only remove the server's own file, the player gets the
  older one from the published world.
- **A file from a backup:** do not bring back the file of a player whose data
  was erased after that backup. `atoll restore` repeats such erasures. A file
  that you copy by hand skips them.

Advancements of another Minecraft version do not refuse the player if the file
is complete JSON and names its version. They are not loaded, nothing is saved
over them, and the player earns no advancements or rewards until the file fits
the server again. A single item that the server does not know is still dropped
when its owner joins.

## Stored chunks or entities cannot be read

A checkpoint that fails with `Entities were not saved` names chunks whose
stored entities cannot be read. The entities that are there now stay in the
running world and are lost when the server stops.

A log line with `has an invalid entry` or `holds a damaged chunk` names the
dimension, the folder and the region file, and gives the position of the chunk
(`chunk_x`, `chunk_z`). A power cut can leave this behind. The server loads
everything else and never replaces the damaged chunk with new terrain. If the
whole file cannot be read, a stopped server does not start again until the file
is repaired.

Repair a region like a player file: save a good copy first, stop the server,
then replace the file. Several files can have the same name, one for each
dimension in `region` and one in `entities`, so compare all three parts with
the log line. Never replace a file while the server runs, because the server
keeps region files open. One file holds 32 by 32 chunks. All of them go back to
the time of the copy, so take the files of `region` and `entities` from the
same checkpoint.

## A restored installation does not start

`atoll up` ends with `Local node repeatedly exited` and the log repeats
"inconsistent assignment, identity or resource reservation". The backup holds
node files that are newer than its control plane records. Restore the same
generation again with a current Atoll, into a new directory.

If it still fails, keep the restored copy offline. Try an older generation
with [the same checks](restore.md#check-the-backup). Current restores leave
out the local node's `cursor.json` and ask it to compare records at first
startup. Never delete that file by hand to force a server to start.

## Services

- `journalctl -u atoll.service` shows the log of a unit. Replace the name
  for the split roles.
- `status=217/USER` means the `atoll` account is missing. Run
  `sudo systemd-sysusers /etc/sysusers.d/atoll.conf`.
- `Permission denied` under `/var/lib/atoll` usually means the bootstrap ran
  as another user. Check ownership of the affected files before giving the `atoll` account access.
- The node agent reads `ATOLL_NODE_TOKEN` and, until activation,
  `ATOLL_ENROLLMENT_TOKEN` from `/etc/atoll/node.env`. Remove the enrollment
  token after the node has been activated.

## Reporting a problem

Include the output of `atoll --version`, the failing command, its message
and trace ID, and the relevant log lines. Remove tokens, passwords and
player names first.

## Next

- [Use Atoll in a terminal](terminal.md) checks the running server and its address.
- [Restore a backup](restore.md) recovers data in a separate folder.
