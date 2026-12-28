# Troubleshooting

Atoll prints one line per problem with a hint, and a trace ID for errors
from an operation. `--json` turns both into machine-readable output. Set
`RUST_LOG`, for example `RUST_LOG=info`, for more detail from `atoll up`.

| Message or symptom | Cause | Fix |
|---|---|---|
| `Cannot bind Studio and API. Check --listen-api` | Another program uses port 8080. | Start with `--listen-api 127.0.0.1:8081` or another free loopback port. |
| `Cannot bind Java proxy. Check --listen-public` | Another server uses port 25565. | Start with `--listen-public 127.0.0.1:25566` or stop the other server. |
| `--listen-api requires a loopback address` | Studio, the API and MCP are local in all-in-one mode. | Reach them through an SSH tunnel, or run `atoll api serve` with TLS for remote access. |
| `--offline-dev requires a loopback Java listener` | Offline mode skips account checks. | Use it only for local tests, without `--listen-public` on another address. |
| `Cannot open port 8081 for resource packs` | Another program uses the port. | Start with `--listen-packs 0.0.0.0:8082` or another free port, and forward that one in your router. |
| `Without account checks anybody can call themselves by your name` | `--friends` and `--offline-dev` were used together. | Leave out `--offline-dev`. |
| `Nobody can sign in to Studio yet` | The data directory has no owner account yet, and Atoll had no terminal to ask for a password in. | Stop Atoll, run the printed `atoll auth bootstrap` command, then start it again. |
| Nobody can sign in, or a password no longer works | It was forgotten, or it came from an invitation and its 7 days are over. | See [I forgot my password](#i-forgot-my-password). |
| `Choose your own password first` | You signed in with a password that somebody else made. | Open Studio, sign in and choose your own. Then run `atoll auth login` again. |
| `You are not signed in to …` | No session is saved for this host, or it has ended. | Run `atoll auth login`. A session ends after 30 minutes without use or 12 hours in total. |
| `Staff approval required` | The change needs a staff member to confirm its exact plan. | Follow the next step in the message. Staff can use `atoll ops call <operation> --review`; `atoll ops call plan.list` shows plans that wait for them. |
| `atoll status` says `Atoll is not running in this data directory` | Atoll is stopped, or it uses another data directory. | Pass the same `--data-dir` as `atoll up`. |
| `Waiting for a game server from an earlier run to exit` | A game server from a crashed run still holds its world. | Follow the printed instructions to end that process. Atoll then continues on its own. |
| Players see an authentication error | Online mode could not verify the account with Mojang. | Check outbound HTTPS from the host. The proxy denies logins while verification is unavailable. |
| My friend cannot join and reads "This network is private" or "This network is closed right now" | Only invited people or only the team can join. | Open **Settings**, **Joining** in Studio and invite the friend's Minecraft name, or let everyone in. See [Who can join](who-can-join.md). |
| A player sees "The connection to the server was interrupted" | The proxy ended the connection: no server could take the player, the client did not answer in time or it sent an invalid packet. | Look for `Proxy ends a player's connection` in the log of `atoll up`. It names the cause, the step the player was in (`step`) and the server, and no player. `A player was kicked` stands for a kick by a server or a rule. `A server did not take an arriving player` means that the player was moved to a lobby instead. `A write kept the store busy` near it means that the disk or a long change held up the control plane. |
| A player sees "The server could not load your saved data" | The player's file or advancements exist on the server, but cannot be read or are damaged. The login is refused so that no save replaces them. | See [A player file cannot be read](#a-player-file-cannot-be-read). |
| A player sees "Your previous session is still closing" | The same player is still connected, or their last save has not finished after ten seconds. The server lets nobody in before that save. | Try again. If it stays, check the disk and the log for a save that hangs. |
| A player waits in an empty world and is not moved on | The control plane does not answer the proxy, or no server is free. In the first case the player reads "The network does not answer at the moment. You stay connected." | Look for `The authority does not answer, a player waits for it` and `A waiting player's queue ticket expired` in the log. The proxy asks again on its own. A player who was in the waiting room keeps the connection for 60 seconds without an answer, a player who has just lost a server for 20 seconds. |
| A player who wanted to join a game ends up in the lobby | The queue of that game refused the player: it is full or closed, the player still has a place in another queue, or an earlier match is still on record. The player reads "This mode is full or about to start" in the first case. The log does not say which. Players whose match server has just ended probably meet the last case, but no run has confirmed that yet. | Look for `A queue refused a player, who now waits for a lobby` in the log and compare it with the queues and matches at that time. The player can join the game again when the reason is gone. |
| The loader reports a `GLIBC_2.x` version as not found | The Linux host's glibc is older than the archive needs. `manifest.json` records the minimum, at most 2.35. | Use a newer distribution. |
| macOS refuses to open `atoll` | The archive is not notarized and the browser marked the download. | Run `xattr -d com.apple.quarantine atoll atoll-proxy` in the archive directory after verifying the checksum. |
| "This build carries no game templates" | Only release archives embed them. | Run `cargo xtask games` first and start Atoll in the repository. |
| A source build of `atoll up` asks for `target/studio` | Only release archives embed Studio. | Run `cargo xtask studio` first, or pass `--studio-dir`. |

## I forgot my password

Ask somebody who runs the network. They open **Settings → Team**, choose
**New password** in the menu next to your name and send you the text. That
password works for 7 days, and you choose your own when you sign in. They need
every right that you have. Only an owner can do this for an owner.

If you run the network yourself, choose a new password on the machine. Stop
Atoll first, because only one process can open its data:

```sh
./atoll auth reset-password owner
```

Use your own sign-in name if it is not `owner`, and the same `--data-dir` as
`atoll up`. The command asks for the new password twice and shows nothing
while you type. It signs you out everywhere. Then start Atoll again.

Whoever can open the data directory can do this. Keep other people on the
machine out of it.

To change a password that you still know, open the button with your initial in
Studio and choose **Change password**.

## My friend cannot join

Check these in order.

1. **Atoll is open to other computers.** Its start message has an address "in
   your home network". If it does not, stop Atoll and start it with
   `atoll up --friends`.
2. **The firewall of this computer lets Atoll through.** Test it from another
   computer in your home network, with the address Atoll prints. If that fails,
   allow incoming connections for `atoll`, or for the TCP ports 25565 and 8081.
   macOS asks at the first start. You can change the answer in System Settings
   under Network > Firewall.
3. **The router forwards both ports.** Friends from elsewhere need the TCP
   ports 25565 and 8081 forwarded to this computer. The home address of a
   computer can change, so give it a fixed one in the router. Your own public
   address often does not work from inside your home network, so let a friend
   test it.
4. **You have a public address of your own.** Compare the address your router
   shows with the one a website shows for you. If they differ, or if yours
   starts with `100.64` to `100.127`, your provider shares one address between
   several customers and no forwarding helps. Ask the provider for a public
   IPv4 address.

If a friend joins but gets no resource pack, port 8081 is the one that is
closed. If Minecraft refuses the account, your friend needs to sign in to the
launcher again.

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
`world` folder. Next to it, `data/usercache.json` lists the UUID of each player
name. The files in the world folder are `players/data/<uuid>.dat` and
`players/advancements/<uuid>.json`.

If the cause is a permission or a disk error, fix it. The player can join again
without a restart. If the file is damaged, work in this order:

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

If you cannot update, do this in the folder that you just restored, and only
there:

1. Stop Atoll, and make sure that the old installation no longer runs.
2. Delete `node/dev/cursor.json` in the restored folder.
3. Start `atoll up` with that folder.

If the message comes back, restore an older generation with `--generation` and
repeat the steps. If an earlier version ends with `Lobby startup failed`
instead, start `atoll up` once more. Never delete this file in a folder that
was not restored: it keeps the node from following an outdated control plane.

## Services

- `journalctl -u atoll.service` shows the log of a unit. Replace the name
  for the split roles.
- `status=217/USER` means the `atoll` account is missing. Run
  `sudo systemd-sysusers /etc/sysusers.d/atoll.conf`.
- `Permission denied` under `/var/lib/atoll` usually means the bootstrap ran
  as another user. Run `sudo chown -R atoll:atoll /var/lib/atoll`.
- The node agent reads `ATOLL_NODE_TOKEN` and, until activation,
  `ATOLL_ENROLLMENT_TOKEN` from `/etc/atoll/node.env`. Remove the enrollment
  token after the node has been activated.

## Reporting a problem

Include the output of `atoll --version`, the failing command, its message
and trace ID, and the relevant log lines. Remove tokens, passwords and
player names first.
