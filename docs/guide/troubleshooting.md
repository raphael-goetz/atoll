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
| `Press Ctrl-C to set up the first owner` | The data directory has no owner account yet. | Stop Atoll, run `atoll auth bootstrap` with the same `--data-dir`, then start it again. |
| `You are not signed in to …` | No session is saved for this host, or it has ended. | Run `atoll auth login`. A session ends after 30 minutes without use or 12 hours in total. |
| `Staff approval required` | The change needs a staff member to confirm its exact plan. | Follow the next step in the message. Staff can use `atoll ops call <operation> --review`; `atoll ops call plan.list` shows plans that wait for them. |
| `atoll status` says `Atoll is not running in this data directory` | Atoll is stopped, or it uses another data directory. | Pass the same `--data-dir` as `atoll up`. |
| `Waiting for a game server from an earlier run to exit` | A game server from a crashed run still holds its world. | Follow the printed instructions to end that process. Atoll then continues on its own. |
| Players see an authentication error | Online mode could not verify the account with Mojang. | Check outbound HTTPS from the host. The proxy denies logins while verification is unavailable. |
| A player sees "The connection to the server was interrupted" | The proxy ended the connection: no server could take the player, the client did not answer in time or it sent an invalid packet. | Look for `Proxy ends a player's connection` in the log of `atoll up`. It names the cause, the step the player was in (`step`) and the server, and no player. `A player was kicked` stands for a kick by a server or a rule. `A server did not take an arriving player` means that the player was moved to a lobby instead. `A write kept the store busy` near it means that the disk or a long change held up the control plane. |
| A player waits in an empty world and is not moved on | The control plane does not answer the proxy, or no server is free. In the first case the player reads "The network does not answer at the moment. You stay connected." | Look for `The authority does not answer, a player waits for it` and `A waiting player's queue ticket expired` in the log. The proxy asks again on its own. A player who was in the waiting room keeps the connection for 60 seconds without an answer, a player who has just lost a server for 20 seconds. |
| A player who wanted to join a game ends up in the lobby | The queue of that game refused the player: it is full or closed, the player still has a place in another queue, or an earlier match is still on record. The log does not say which. Players whose match server has just ended probably meet the last case, but no run has confirmed that yet. | Look for `A queue refused a player, who now waits for a lobby` in the log and compare it with the queues and matches at that time. The player can join the game again when the reason is gone. |
| The loader reports a `GLIBC_2.x` version as not found | The Linux host's glibc is older than the archive needs. `manifest.json` records the minimum, at most 2.35. | Use a newer distribution. |
| macOS refuses to open `atoll` | The archive is not notarized and the browser marked the download. | Run `xattr -d com.apple.quarantine atoll atoll-proxy` in the archive directory after verifying the checksum. |
| "This build carries no game templates" | Only release archives embed them. | Run `cargo xtask games` first and start Atoll in the repository. |
| A source build of `atoll up` asks for `target/studio` | Only release archives embed Studio. | Run `cargo xtask studio` first, or pass `--studio-dir`. |

## Masked chat

A message that arrives as `***` matched a `mask` rule of the network's chat
filter. The rule replaces the whole message, for every player.
`chat.config.get` lists the rules and `chat.filter.evaluate` tests a text. A
standalone server has its rules in
[`[server.chat]`](../../crates/atoll-server/README.md#standalone-public-chat)
of its settings file. The profanity filter of a Microsoft
account does not matter: the client reports it, but in Atoll it
[masks nothing](../architecture/chat.md#text-filtering-requested-by-the-client).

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
