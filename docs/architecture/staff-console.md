# Live staff console

Staff have a live view of the network and a safe way to watch a player. It
covers
[MD-002 and MD-033 to MD-036](../requirements/moderation.md#staff-console-and-live-support).
Studio shows it under **Players**, on the tabs **Players** (`/players`, and
`/players/live` for who is online) and **Chat** (`/chat`).

## Player directory

`player.directory` (capability `players.read`) lists online players with
their name, server and time online, sorted by name, with a search and a
server filter. The [directory](../../crates/atoll-auth/src/players/console.rs)
reads the session authority, so it shows what the proxy last reported.

| Field or action | Needs |
| --- | --- |
| Name, server, online since | `players.read` |
| In `player.list`: name, online, last seen | `players.read` |
| In `player.list`: first visit, number of visits, time connected | `players.sessions` |
| Session (epoch, proxy, world), proxy and world filters | `players.sessions` |
| Spectate and Teleport actions | `players.sessions` and `moderation.observe` |

Supporters see the rows for `players.read`; moderators see them all. Every
login, transfer and disconnect of a visible player appends a
`player.directory.changed` event. A person hidden with `social.hide` causes one
event when they are hidden and one when they are shown again, and none in
between. The event names only the network. The page subscribes to
`player.directory` on the event socket and reloads on each event, so a join, a
move or a leave appears without a manual reload. Pausing keeps the list and counts missed changes.

A host started with `atoll up` writes down regularly that its proxy is alive.
After a crash or a power cut, the open sessions end at that moment and not at the
next start. An installation with separate proxies does not have this: a session
of a lost proxy ends when that proxy is retired.

Each row action is bound to the exact session it showed: the player, the
session epoch and the destination. Studio reviews that scope before
confirming. If the player moved or logged in again, the epoch no longer
matches and the action is refused without changing anything.

`player.list` returns the retained visits of a network, newest first. It holds
everybody who is online or has a visit within the retention period for
`history`. Filter by name `prefix` and use a `limit` of 1–100. Over HTTP, pass
`next_cursor` as `cursor` on the next request envelope and keep the input
unchanged. With `reference` the list holds exactly that person or nobody.
Without `players.sessions`, it leaves out the first visit, the number of visits
and the time connected.

A person hidden with `social.hide` appears in no list, and the counts of
connections stay true. Only staff who may act on people
(`moderation.sanction`, `players.identity`, `players.links` or
`social.moderate`), and those who answer privacy requests (`privacy.export` or
`privacy.erase`), can still look up the exact name. Everybody else gets
“Unknown player”, as for a name that does not exist, also from
`player.sessions` and `observe.start`.

Readers who may not act on people do not see a hidden person in game results
either. `concealed` says how many entries are missing, and a hidden winner is
called “Hidden player”. The recipients of a public message leave hidden people
out in the same way. `chat.stream` does include what a hidden person writes,
because the players on the server read it too.

To kick a hidden person who is online, pass `session: true` to `player.lookup`.
It adds the live session that the kick needs, for staff who may act on people.

### Names that change hands

The new owner of a Minecraft name gets it at their next login. The earlier
holder keeps everything else: sanctions, reports, links, friends and support
conversations belong to the person and never to the name. Until they return
under their new name, lists show the old one with `former_name: true`, and the
search finds both people. In the game it reads “(former name)”. A network
started with `--offline-dev` cannot tell who owns a name, so there a name stays
with the first player who used it.

## Support inbox

`support.list` (capability `support.read`) is also a live subscription. Its
events name only the network. Studio reads the list and the open conversation
again after each one. See [support conversations](support.md).

## Chat stream

`chat.stream` (capability `moderation.chat`) pages through delivered
public chat after a cursor. Only channels whose retention is public can
be read. Filtering by any other channel is refused. The page sets `gap`
when entries are missing anywhere in the range it scanned, even after
the last surviving message. A filter advances the cursor over messages
it skips without counting them as gaps.

The history is kept in memory, so cursors start over when the host
restarts. A cursor above the newest entry is answered from the oldest entry
with `gap` set, and the live channel ends with a conflict until the reader
has read a page. A restart that already collected more messages than the
saved cursor counts cannot be told apart from normal progress.

A paused page reads nothing, also when its connection comes back. It counts
updates and continues from the kept position on Resume. If the host restarted
meanwhile, it notes the missing lines and waits for Resume.

The Chat page catches up from its saved cursor over REST, then follows
the live channel. The socket rechecks the grant every 250 ms. When access
is revoked, the stream ends with a refusal and a resume from the saved
cursor is refused on REST and on the socket alike. Each read is audited
without its content.

## Spectate and teleport

An observation moves the linked staff character to the target. The
[state machine](../../crates/atoll-moderation/src/observe.rs) decides
each step; the [engine hooks](../../crates/atoll-pumpkin/src/tick/observe.rs)
carry them out at the tick boundary.

### Link a character

**Create link code** in the panel of a player (`observe.link`) returns a
command such as `/link K7…`. The staff member types it in the game with the
character to use. The proxy consumes the command, so no server and no other
player sees it. A code works once, for five minutes, and only while the
staff session that created it is valid.

The code alone links nothing. The game names the staff account and asks for
`/link confirm`, within the same five minutes. So nobody is linked without
reading whose account it is. The question also says what a link means: the
account can move the character and change its game mode, and the character
acts for the account and builds with its rights. Links from before that sentence existed still serve
for observing. `/build` refuses them until the same character has confirmed a
new code. The player can end the link at any time with
`/link remove`, which also ends a running observation. Staff with
`players.links` can use `player.unlink`. Players link a Discord account with
`/link discord`, which is [a separate link](moderation-integrations.md#linking-a-minecraft-player-to-discord).

### Who carries out the steps

The [worker](../../crates/atoll-proxy/src/sanctions/observe.rs) on the
proxy that holds the staff character asks the session authority for
outstanding steps, runs them and reports back. It keeps no state: after a
restart it continues from the stored stage. Transfers use the normal
admission path, including sanctions and seats.

A step for a game server travels over the
[handoff preface](../../crates/atoll-control/src/handoff.rs) of its Java
port. Both sides prove the forwarding key for that server and generation,
and the server's challenge makes each request single use. Only servers that
the node agent manages answer these requests; with standalone servers the
observation closes as cancelled.

### Steps

1. **Snapshot.** The current server records the staff character's
   server, world, position, rotation, game mode, camera and visibility.
2. **Transfer.** The proxy tells the target's server to expect the
   character, then moves it there. It joins as a hidden spectator. If the
   server does not agree, the character stays where it is.
3. **Await readiness.** The destination confirms that both players are
   loaded and reports the target's session epoch. The camera does not move
   before this acknowledgement.
4. **Active.** The character is moved to the target, see below.
5. **Restore.** On stop, rejection, failure, timeout (15 seconds per
   stage, 30 minutes in total), a disconnect or a target that moved, the
   character returns to the snapshot: same server, position, rotation,
   game mode, camera and visibility.

| Way | What the staff member gets |
| --- | --- |
| Spectate | Sees through the target's eyes |
| Teleport | Appears next to the target and flies freely |

In both ways the character is a spectator: it passes through blocks and
cannot build, fight, pick up or open anything. Other players get no body,
armour or held item, no entry in the player list and no join or leave
message, from the moment it arrives. Players who are spectators themselves
can see it. If the target is on the same server, the character
disappears when the observation starts.

The character's own place and game mode on the target's server are recorded
on arrival. Every save writes that record while the observation runs, also
after a disconnect, so the next normal visit starts where the last one ended.

The authority also ends an observation when the target's session changes,
the staff character leaves the target's server on its own, or the staff
account loses `moderation.observe` or its link.

A restore always ends. A character in another world of the same server is
moved to the recorded world first, still as a hidden spectator. If the recorded server no longer exists,
or does not take the character within 60 seconds for any reason, a full
server included, the way home is given up. The time counts from the end of
the observation, or from a later reconnect. The character stays on its
current server and the observation closes as not restored. It goes to its own
place there, in its own game mode, or to the spawn in the server's default
mode if it has no place there. It stays a hidden spectator until it has
arrived, so it never falls from where the spectator flew. From then on the
server saves its actual place again. A character that logged in again since
the observation and is not a spectator keeps both its mode and its place; only
a spectator without a recorded place goes to the spawn.
Visibility follows the potions active at that moment, not the snapshot.

Limits: the staff character uses a normal seat on the target's server, and
it cannot follow a target into a separate arena match world. The server then
refuses and the character is restored. Nothing is done to a dead player: an
observation of one waits until the player respawns or the stage times out,
and a staff character on the death screen of its recorded server is restored
once it respawns. From another server it is moved home at once, dead or not.
A narrow gap remains, never observed so far: after a respawn the engine waits
for the center chunk before it teleports the player to the spawn. If that
takes more than three seconds, the player already counts as present, and the
teleport can still undo a restore or an observation. A builder on a build
server who gets Creative back on the same connection has the normal Creative
abilities, without the flight and damage limits of the role, until the next
login.

Only an acknowledgement from the destination with the current target
epoch activates the observation. A different server counts as a failure
and a different epoch as a moved target. Without a snapshot there is
nothing to restore, so the observation closes as cancelled. A
disconnected character is restored when it next arrives; a restore that
does not complete is repeated each stage timeout.

Observations are stored in `moderation.observations`, keyed by network
and staff character. The audit log records each end as
`observe.restored`, `observe.interrupted`, `observe.cancelled` or
`observe.unrestored` (the previous place was not available).

The built-in moderator role grants `moderation.chat` and
`moderation.observe`.
