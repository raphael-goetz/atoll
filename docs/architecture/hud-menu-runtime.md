# HUD and menu runtime

This runtime delivers
[fonts and HUD layouts](../development/fonts-and-hud.md) to players. The pure
layout in `crates/atoll-content/src/hud/layout.rs` decides every line.
The [engine adapter](../../crates/atoll-pumpkin/src/hud.rs) owns handles,
scopes, expiry and restoration and sends vanilla packets. The boundaries
follow [CT-034](../requirements/content.md) and GM-023 in
[gameplay](../requirements/gameplay.md). [Menus](#menus) cover CT-035, CT-036
and GM-025.

## Handles and scopes

`RunningEngine::install_huds(HudContent)` returns a cloneable `Huds`. The
host keeps it for the run. Every `HudCommand` names a full `HudHandle`
(viewer, scope, handle ID). The handle is never authorization: the runtime
checks that the scope is live and belongs to the same viewer, and that update
and remove name a live handle with the same identity. A refused command sends
nothing.

| Scope | Opened by | Ends when |
| --- | --- | --- |
| `HudScope::Server` | `Huds::open_scope` for an online player | The player leaves this server, including a server switch through the proxy |
| `HudScope::Match` | Same, bound to the player's current world | The player leaves that world (match end, move to another match) or the server |

`Huds::close_scope` ends a scope early. Leaving drops all state of the
viewer without sending packets. `Huds::shown` and `Huds::viewer_count`
list live presentations for tools and leak checks.

## Surfaces

Each create or update renders `HudRegistry::preview` with the view's release,
HUD, locale and values. The view names the locale; `Huds::locale` returns the
client's own setting (`en_us` becomes `en-US`).

| Surface | Packets | Several handles |
| --- | --- | --- |
| `action_bar` | `SET_ACTION_BAR_TEXT`, resent every 2 s before the client fades it | The newest is shown |
| `notice` | Same packet. Covers the action bar for `duration_ticks` (50 ms each) | The newest notice wins. On expiry the covered line is sent again |
| `boss_bar` | `BOSS_EVENT` add, title update, remove. White, no notches, full | One bar per handle |
| `title`, `subtitle` | `SET_TITLES_ANIMATION` (no fade, very long stay), `SET_SUBTITLE_TEXT`, `SET_TITLE_TEXT`; `CLEAR_TITLES` when both are gone | The newest of each line is shown. A subtitle alone is sent with an empty title |
| `sidebar` | Objective `atoll_hud` with blank numbers, `SET_DISPLAY_OBJECTIVE` slot 1, one `SET_SCORE` row per handle with the line as display name; `RESET_SCORE` and objective removal | Rows sort by creation, oldest on top |

Identical lines are not resent, except for the action bar refresh. No
shaders are involved: the base pack's bitmap and space fonts draw icons and
offsets on a stock client.

## Pack fallback

`HudContent::release` names the release whose base pack carries the fonts.
Views for another release are refused. A viewer sees icons only when the
proxy's pack gate reports `base_usable(release)`, or when `direct_pack` is set
for a connection without a gate. Otherwise the line keeps only the children
in the default font: the localized text and numbers. Icons, bars and spaces
are dropped, so the text stays readable (CT-022).

## Restoration

A `PlayerRespawnEvent` schedules `Huds::restore` 250 ms later, after the
respawn packet. Restoration removes and re-adds the sidebar objective, adds
every boss bar again and resends titles and the action bar. Hosts call
`Huds::restore` after anything else that clears the client.

## Managed servers and operations

`crates/atoll-server/src/hud.rs` loads fonts and HUDs from the pinned
release's `registry` artifact with `atoll_pack::compiler::release_hud_registry`
and installs them after the engine starts, next to blocks. Managed servers
never assume the pack: without a proxy gate viewers get the fallback.

`hud.show` and `hud.clear` (`crates/atoll-ops/src/hud_live.rs`) queue a
reserved console line (`atoll:hud `) through the same relay and permission as
`actor.spawn`. `hud.show` checks that the HUD exists in the published release
and, with a locale, that it renders. The server keeps one server-scoped handle
per player and caller-selected slot. Showing a used slot updates it in place.
A player who rejoined gets a fresh scope. The whole line must fit the
256-byte relay limit, so keep values short.

Both operations, `menu.open` and `menu.close` refuse a player who has no
confirmed seat on the instance; `player.directory` shows the current one. It
lists a player who is still joining too. The refusal then says that the player
has not arrived yet, with `reason: "arriving"` in its details: nothing was
queued, plan again in a moment. The
answer has `state: "queued"` and says in `rejection` where a later refusal
appears: as a warning in `instance.logs`. It never means that the player saw
the HUD or the menu.

## Menus

The first table is for people who build a network. The sections after it
describe the implementation. The [menu guide](../guide/menu-actions.md) has the
steps in Studio.

### What works and what does not

| You want | State |
| --- | --- |
| Show a menu with icons, names and several pages | Works. Nobody can take or move the icons. |
| Open a menu for a player from the console, the CLI or an AI tool | Works with `menu.open`. |
| Open a menu when a player uses an item | Works. List the item in the menu's `opened_by`. |
| Let only some players use the item | Works. Set the item's `permission` node. |
| A click that opens another menu | Works. |
| Show each player rows of their own, such as their quests | Works with a [list of an installed part](#lists-of-parts), from a menu or a chat command. |
| A click that tells the running game something | Works while the player is in a match whose build is the one the release names. |
| Show the player's name, players on this server, the time | Works. An open page updates by itself, at most once a second. |
| Show players in the whole network or in a group, the server's or group's name | Works. The numbers are about two to four seconds old. A dash means that the value is not known. |
| Show the player's place in a queue | The proxy shows the position in limbo. The lobby menu closes when the player leaves the server. |
| Show whether maintenance is planned for now | Works, from the network settings in the same release. |
| Show the player's rank | Shows a dash until ranks have a source. Atoll has no ranks for players. |
| Send a player to another group with a click | Works with `atoll up`, including groups with a waiting room. |
| Run an Atoll operation with a click | Works after an operator approved the operation, see [Operations](#operations). |
| Give a kit with a click | Works. The kit's items are in the same release. A waiting time starts again with the server and does not follow the player to another server. |
| Give a reward with a click | Currency only, once per player and reward ID in the network. |
| Show a menu to a player who declined the resource pack | Works. Icons show as the plain item with their name. |
| Use a menu from a published release on a managed server | Works. The lobby follows the `dev` environment and loads each release published there, [live when it can](content-delivery.md#which-changes-are-live). Other groups follow an environment once an operator sets it. |

A click whose action does not work or is not allowed changes nothing. For
transfers, operations and kits the player reads a short reason in the chat.
The server log has the details.

### Engine windows

`RunningEngine::install_menus()` returns `Menus` and a receiver of
`MenuEvent`s. The host renders a `MenuView`: a title component, 1 to 6 rows
and decorative stacks (vanilla item, optional `item_model`, name component,
optional action ID). The [adapter](../../crates/atoll-pumpkin/src/menus.rs)
opens it as a generic chest window with its own screen handler.

- Stacks never move. Every click is answered with a full resync and an empty
  cursor, so client predictions are undone in the menu and in the player's
  own 36 slots. Shift-click, drags, hotbar swaps, throws, clones, double
  clicks and right clicks never run an action.
- Only a plain left click on a slot with an action ID, made against the state
  ID the server sent last, reports `MenuEventKind::Action(id)`, once, with the
  server-owned view revision. Patch P064 passes the clicked state ID to the
  handler. Every other click reports `Refused`.
- `Menus::update` replaces the contents in place under a new revision for a
  changed binding or page with the same title and rows. A different title or
  row count reopens the window (the client cannot retitle one). Clicks against
  older contents are stale. `Menus::close` and the client closing report
  `Closed`.

### Kraken menus on managed servers

`Menu::render_page` (`crates/atoll-kraken/src/builtin/interactions/mod.rs`)
renders one page in the viewer's locale through the menu's fallback policy.
`crates/atoll-server/src/menus.rs` resolves `atoll.menu` entries from the
pinned view, item icons (material and model) from the release's item registry
and a page `background` glyph from its font registry. The title starts with
the background bitmap shifted eight pixels left, then the cursor returns for
the localized title. A viewer who does not have the release's pack gets each
icon's plain material with its label, and no background (CT-022). The proxy
tells the server for each connection which pack the client confirmed. The page
is drawn again when that changes. A server without a proxy that delivers packs
cannot know, and assumes that every player has the pack. Each clickable slot uses its index as the action ID. The
runtime ignores events for older pages. View revisions increase over all
windows of a server, so a late close event never matches a newer window.

### Opening with an item

The runtime subscribes to the engine's item events. Identity, cooldown and the
item's `permission` node are checked before the event is reported as allowed.
Only an allowed use opens the menu, in the client's language. If two menus of a
release list the same item, the one with the lower content ID opens and the
server logs a warning.

### Spectators

Menus work in spectator mode, for example for eliminated players. All other
windows stay read-only for spectators. The client uses no items in this mode,
so open their menu with `menu.open`.

### Actions

Each allowed click is handled once, in the order of the player's clicks.
Clicks and item uses that open a menu share an allowance per player: ten at
once, then ten a second. More are ignored before they reach the queue that all
players share, with at most one log line per player in 30 seconds. Rejected
actions log at most one line per player in 10 seconds, with the number left out.

| Action | Result |
| --- | --- |
| `open_menu` | Opens the other menu's first page, unless the viewer closed the window meanwhile |
| `emit_event` | Sends the event as a signal to the game of the viewer's match |
| `transfer` | Moves the player to the group that the route names in the release's network settings |
| `run_operation` | Runs an operation that an operator approved, see [Operations](#operations) |
| `give_kit` | Puts all stacks of the kit into the inventory, or none |
| `give_reward` | Credits a reviewed currency reward once in the network ledger |
| `interact` | Delivers the selected entry and action to subscribed network recipes |

A game event needs a running match with the viewer in it. That match must run
the exact component of the release's game entry, and the entry must declare the
event. The game receives `signal(name, payload)`. The payload is the player's
handle in that match as a decimal number, the same `PlayerId` that
`player_joined` reported.

Engine permission nodes are checked at every click and item use. All are
granted by default. No operation can deny one to a player yet: that waits for
ranks that can set nodes. Until then every player who can open a menu can use
all of its actions.

| Node | Covers |
| --- | --- |
| `atoll:menu.open` | Opening a menu with an item or the `open_menu` action. `menu.open` from an operator is not affected. |
| `atoll:menu.emit` | The `emit_event` and `interact` actions |
| `atoll:menu.transfer` | The `transfer` action |
| `atoll:menu.operation` | The `run_operation` action |
| `atoll:menu.kit` | The `give_kit` and `give_reward` actions |

Writing a menu with any action except `give_reward` needs only `cms.write`,
which the built-in developer and admin roles have. `give_reward` also needs
`rewards.settle`. At claim time the publisher must still have both
`content.publish` and `rewards.settle`.

A kit entry goes to the slot the kit names, or to the first free slot if that
one is taken. Equipment is worn if the place is empty. With `cooldown_seconds`
the same player waits that long before the next one. The server keeps the
waiting time in memory, so it starts again after a restart and is separate on
each server. It is one hour at most and only a brake against repeated clicks.
The ledger keeps its record of a currency claim across server restarts.

### Clicks for the control plane

A server has no connection to the control plane. For `transfer`,
`run_operation`, `interact` and `give_reward` it writes one small file that names the player, their visit,
the menu, the page and the slot. The node that runs the server hands it over with
`node.live` (`crates/atoll-node/src/live.rs`) and deletes it after the answer.
The control plane does not take the action from the server: it reads it from
the immutable release that the server's assignment names
(`crates/atoll-auth/src/players/menus.rs`).

- Each click has a number that is used once per server process. A repeated
  number is the same click and never runs twice.
- The clicks of one player run one after the other.
- A click counts for ten seconds. The managed server keeps the epoch from the
  authenticated reservation on the exact Java connection. A menu, figure,
  dialogue or furniture event carries that epoch when it leaves the engine.
  The control plane checks it against the previous epoch recorded on entry,
  both when the node delivers the click and when work starts. A missing or
  older epoch expires the click, even after a return to the same process.
  A changed release or a control plane restart also expires it.
- The click queue keeps results in memory for one minute after completion.
  A restart expires the visit. Committed part and reward receipts survive,
  even if the player never received the reply.
- If the control plane did not answer in the last 15 seconds, the server
  refuses the click at once.

The plan that publishes a release names the group behind each route, with its kind
and environment. It warns if the group does not exist or if menus cannot move
players there (`crates/atoll-ops/src/kraken.rs`). This is the moment to notice a
wrong group.

For `transfer`, the control plane checks the source session and resolves the
route to a group in the same environment. It refuses `build`, `dev`, `proxy`
and `limbo` groups. Routing excludes canaries. The proxy that holds the
connection requests each move once and checks the source epoch again before
switching. A full or missing direct destination leaves the player in place. A
proxy without a connection to the control plane cannot take menu moves.

For a published arena game, the route needs the managed room that `game.launch`
created. Removing it or switching off matchmaking closes the route. If Kraken
withdraws the game's release, players who joined through a menu and are still
waiting return to a lobby. Launch an available release to reopen the route. A
player ready to enter a lobby has priority for the last shared network place.
Games can still start while the lobby is full.

For a waiting room, the proxy first moves the player to limbo with the usual
session handoff. Only the new epoch can join the line. The queue writer
resolves the group to its current room and applies the same sanctions, party
checks, rating, latency, limits, priority and arrival order as an address
join. A ticket creates demand even if the group has no running server. Its
room host is used for placement. Reconnecting at the lobby address during
grace reattaches to the same ticket. A late renewal during grace keeps the
original ticket and its place when the same visit still owns it.

`/play <key>` on the proxy takes the same way as a `transfer` to a waiting
room, without a menu. The proxy asks the control plane for the games open to
that session (`Request::Games` on the `/sanctions` exchange), so a proxy on
another machine needs nothing else. The control plane works on four of these
requests at a time and refuses more with status 429.

`/lobby` on the proxy is a move to the fallback route, as after a closed server,
but the player keeps the old world until a lobby has taken them. The seat of the
round is free after that. The queue still refuses the player for other matches
until the round has ended (`Request::Round`).

`/cancel`, a full or locked room, a lost ticket or a refused game sends a
menu entrant back through normal lobby admission with a reason. Cancellation
still counts during a switch until the destination seat is confirmed. The proxy
keeps limbo alive until a lobby has space. A transient lack of game capacity
keeps the ticket in line. Withdrawing a member invalidates the party's
unconfirmed seats. A finished match uses the usual return to a lobby. See
`crates/atoll-proxy/src/session/rooms.rs` and
`crates/atoll-control/src/admission/queues.rs`.

### Lists of parts

A menu names a list of an installed part in `list` instead of `pages`. The
part describes it, see [Talk with players](../../crates/atoll-part/README.md#talk-with-players).
Everything that opens a menu opens the list too. A chat command of the part
opens it without a menu.

| Step | Where |
| --- | --- |
| Open a window with "One moment…" and write the request like a click, with the list and the player's language | `crates/atoll-server/src/menus/list.rs` |
| Check the visit as for a click. Check that the server's release has the menu with this list, or that the command is switched on | `crates/atoll-auth/src/players/menus/lists.rs` |
| Call the part's function once per entry, from one snapshot | `crates/atoll/src/up/parts/list.rs` |
| Send the rows with the server's next live values | `crates/atoll-node/src/live.rs` |
| Draw the rows, or the part's sentence for an empty or failed list | `crates/atoll-server/src/menus/list.rs` |

The function sees the records of the player who asked and can only read. A
row with a word sends it with the row's entry. From there it is the same event
as a click on a slot, but it proves no place. The server then asks for the
rows again, so the player sees the new numbers. An entry that has left the
content keeps its row for a player who started it, with the version from that
time.

The commands of the network arrive with the live values. The server registers
them in the engine's dispatcher, so the chat completes them, and it sends the
new list to its players when it changes. On Bedrock the rows are buttons with
all their lines. The proxy answers Bedrock commands itself, so it learns these
names from the installation or, on another machine, from the control plane. It
offers them to a player on every arrival and passes on the name only, nothing
else from the client's packet.

| Limit | Value |
| --- | --- |
| Entries per list, first those that the player has taken up | 256 |
| Rows per page | 45 |
| Size of a list for one player | 96 KiB |
| Reads per player in a minute | 40 |
| Lists read at the same time | 4, at most 2 of one part |
| Time of the part for one list | 2 seconds |
| Longest wait of a player | 10 seconds, then a sentence |

### Operations

Naming an operation in a menu gives no right to run it. Somebody approves it
for the network. That needs `network.write`, the operation's own grant and a
human confirmation. The built-in roles developer and admin have
`network.write`, so they can approve when they also hold the operation's
grant.

**An approval opens the operation to every player who can open the menu, click
the NPC, the reply in its dialogue or the hologram, or use the piece of
furniture that names it.** It
cannot be limited to some players until ranks can set permission nodes.

```json
{
  "operation": "group.scale",
  "action": {
    "capability": "network.scale",
    "fixed": {"group_id": "grp_01J00000000000000000000001"},
    "bind": {"network_id": "network"},
    "parameters": {"replicas": {"kind": "integer", "min": 1, "max": 3}},
    "player_wait_seconds": 5,
    "runs_per_minute": 30
  }
}
```

`menu.actions.approve` stores this. `fixed` holds values nobody can change.
`bind` takes a value from the click: `player`, `network`, `group`, `instance`,
`generation` or `release`. `parameters` are the values the menu entry chooses,
within limits. `player_wait_seconds` (1 to 3600, normally 5) is the time one
player waits between two runs, and `runs_per_minute` (1 to 600, normally 30)
counts the runs of all players of the network. For operations with the grant
`instance.console`, such as `menu.open`, it is normally 10. A server accepts 30
console commands a minute from everybody together, so staff keep two thirds of
them. Each approval counts on its own: three such approvals on one server can
use up the whole allowance. Both limits are kept in memory and start again with
the control plane. `menu.actions.list` shows all approvals and
`menu.actions.revoke` removes one from the next click on. An approval stays
until it is revoked and holds for every menu, NPC, hologram and piece of
furniture of the network.

- The operation runs as the principal `menu-actions:<network ID>` in the scope
  of the network, with the one grant that the approval names and no other.
- Only operations with the grants `network.scale` and `instance.console` can be
  approved, and never `instance.console.send`. Some of the operations with
  `network.scale` change a policy or a match, for example `group.scaling.set`
  and `arena.match.game`. Operations with any other grant are excluded.
- The approval is refused if the operation does not exist, has another grant,
  is destructive or always needs a confirmation. A misspelled name is answered
  with the nearest ones.
- A click first runs the operation as a dry run, which stores nothing. If that
  asks for a confirmation, for example in a production environment, the click
  is refused. The player's waiting time starts before the dry run, so a click
  that fails there counts as well. The limit for all players counts only what
  passes it. A plan that is not carried out is removed at once.
- Each network has its own turn: its operations run one after the other, and a
  slow one does not delay another network. One operation may take three
  seconds. After that the click fails.
- The audit row of each run has the actor `menu-actions:<network ID>` and, under
  `metadata.request`, the network, the approval, the menu, page and slot, the
  slot's action, the server and the release. It says `player` and not which
  one: audit rows stay when a player's data is erased.

### Bound text

| Binding | Value |
| --- | --- |
| `player` | Profile name |
| `spectator` | Whether the viewer is in spectator mode |
| `server_online` | Players on this server, the viewer included |
| `time` | UTC wall clock as `HH:MM` |
| `online` | Players on the whole network |
| `group_online` | Players on all servers of this server's group |
| `group` | Name of the group |
| `server` | Name of the group and the server's number in it, such as `lobby-1` |
| `queue_position` | Last known position, or a dash. A waiting player normally sees the proxy's status in limbo. |
| `maintenance` | Whether the maintenance window of the release's network settings is open |
| `rank` | A dash until ranks have a source |

The node asks the control plane for the values from outside the server every
two seconds, and more often while a click is under way. It writes them to a
file that the server reads once a second. A value that is missing or older
than 15 seconds shows as a dash (–), whatever its type. It never keeps a page
from opening.

One such exchange reads the node's instances and the deployment state. The
control plane also reads all live sessions of the store and the queue book,
once a second per network at most: the nodes of a network share the result. An
idle network with ten nodes therefore costs five exchanges and one reading of
the sessions a second.

The values are read when a page opens or is turned, and once a second while it
stays open. The window is updated only when a shown text changed, so a viewer
gets at most one such update a second. A click made just before an update still
counts if the update left the actions of the page and its title unchanged. A
click that ran an action makes every earlier state invalid, so repeating it
does nothing. A changed title reopens the window, because the client cannot retitle
one, and moves the mouse pointer to the middle. Prefer changing values in
labels.

### Paging

A menu with several pages gets arrows to the neighbouring pages in the last
row: previous at the left, next at the right, each in the free slot closest to
its corner. Authored slots are never covered. A last row without room gets one
more row below it, which a page background drawn for the authored row count does
not cover. With all six rows full the arrow is left out and logged.
The arrows are vanilla items, so they work without the pack. Their names
follow the menu's locale: the one given to `menu.open`, otherwise the client's.
The server knows the names in 17 languages. For any other language the client
shows its own translation.

### NPCs, holograms and dialogues

A server shows the [`atoll.npc` and `atoll.hologram`
entries](../development/kraken-interactions.md#npc) of its release that are
placed on its server template or on the map of one of its matches, to the
players in that world and within `view_range`. A map is named by its permanent
ID, or by its map name if the match was created from a map without an ID. An
entry that cannot be shown is logged and left out, and the server starts with
the rest. The engine part is `crates/atoll-pumpkin/src/figures.rs`, the content
part `crates/atoll-server/src/menus/cast.rs`.

- **NPC.** Java shows a mannequin with a texture from the pack. Bedrock shows
  a player actor with a temporary list entry for its skin. Both use the same
  64 × 64 image and arm style. No account lookup is needed. A visitor without
  the pack sees the default look. Head turns are calculated per viewer.
- **Hologram.** Java shows a text display with a separate interaction entity
  for `on_click`. Bedrock shows the nameplate of an invisible stationary
  actor that also receives the click. Both use the same box, sized from
  the widest translation. A [destination sign](../development/kraken-interactions.md#hologram)
  gets the player count for the group named by its published route.
- **Text.** Names, lines and dialogues take the same [bindings](#bound-text) as
  menus. The server looks once a second and sends only what changed.
- **Dialogue.** Java buttons send a random screen token and a choice. Bedrock
  buttons send a connection's form ID and a choice. The server takes one
  answer to the screen it sent last on that visit. The screen
  closes when the NPC goes out of view or is withdrawn. A node without replies
  shows only the button to close it.

A click passes the checks of [hitboxes](actor-runtime.md): the player was shown the
figure, is alive and not a spectator, stands in the same world, and looks at it
within reach. As for actors, walls do not stop a click: the server does not
check whether a block stands between the player and the figure. A reply in a
dialogue is refused from a dead player or a spectator, but the distance is not
checked again. A player who walks away can go on replying, also on the next
screens that a reply opens, until the NPC is out of their view.

After that a click on a figure and a reply in a dialogue run like a click on a
menu slot, with the same allowance, permission nodes, approvals, waiting times
and refusals. For the control plane the entry stands in place of
the menu. A reply is named by its node and position, and the slot 255 means the
figure itself. A click that arrives after the figure is gone has no effect.
After a [live switch](content-delivery.md#the-live-boundary) a click runs the
action of the new release. An open dialogue continues only if its NPC did not
change.

An entry of an installed part can name a figure, such as a quest that asks a
player to talk to somebody. The network tells the servers which ones with their
live values (`crates/atoll-auth/src/players/menus/figures.rs`), and a hologram
without an action gets a box to click then. A click on such a figure is
reported with the slot 254 beside whatever the figure does itself. It reaches
every entry that names the figure and that this player has taken up. Nobody
waits for an answer to it.

| Limit | Value |
| --- | --- |
| Places per entry | 16 |
| NPCs and holograms per map or template, over a release | 128 |
| Places of all NPCs and holograms of a release | 1024 |
| Lines per hologram, units per line | 16, 256 |
| Text of a hologram or nameplate, encoded for the client | 4 KiB |
| Dialogue nodes, replies per node | 64, 8 |
| Nodes from the opening to an end, for a placed NPC | 16 |
| View range in blocks | 4 to 128 |

A game gets the `emit_event` action of a figure like that of a menu. With the
capability `figures` it can show and remove a figure by content ID in the world
of its own match, at the places the entry names for that map. An entry with
`hidden` stays away until then. Both hold until the world closes, so the next
match starts as authored. There is one exception: a change that the game
queues just before its match is reset can still apply to the new world.

### Operator commands

`menu.open` (menu, page, optional locale) and `menu.close`
(`crates/atoll-ops/src/menu_live.rs`) queue reserved console lines
(`atoll:menu `) with the console permission, like `hud.show`.

`kraken.schema.install_interactions` installs the `atoll.menu`, `atoll.npc`
and `atoll.hologram` schemas with the default viewer bindings and action catalog on a running host,
so menu drafts can be created there (item icons also need
`kraken.schema.install_packs`). In Studio, **Install built-in types**
on the page **Content** installs all types. Repeating it changes
nothing. A differing registered version is a conflict. `atoll.menu` is at
version 3, `atoll.npc` at version 4 and `atoll.hologram` at version 2. A host
with an earlier version gets the new one next to it, and its entries stay
valid. To use
the new actions in one of them, move it with the `version` field of
`kraken.draft.patch`, see [Bring an entry to a new version](#bring-an-entry-to-a-new-version).

`kraken.schema.install_gameplay` does the same for `atoll.game`, `atoll.map`,
`atoll.kit`, `atoll.reward` and `atoll.network_settings`. In Studio, the same
button installs them. A menu with `emit_event`,
`transfer` or `give_kit` needs it.

### Bring an entry to a new version

New menus use version 3. A menu of version 1 cannot name an operation, move a
player to another group or give a kit with the built-in roles. Only version 3
can show a [list of a part](#lists-of-parts). To bring a menu to version 3,
call `kraken.draft.patch` in a draft with `"version": 3`, with your
edits or with `"edits": []`, then submit and publish the draft. The fields stay
the same.

NPCs of versions 1 and 2 have no place. To show one,
bring it to version 4 with `kraken.draft.patch` and add `placements`. Version 3 keeps its placements
and skins. A skin must be 64 by 64 pixels. Version 4 adds the option
`"follow_viewer": true` to turn the NPC's head towards nearby players. All
existing NPCs keep their placed facing.

Bringing a menu to version 3 or an NPC to version 4 has two consequences,
because a release that is brought back must keep every entry's schema version:

- `kraken.release.restore` refuses a whole earlier release that holds the
  entry in an earlier version ("restore would change the deployed schema version").
  Restore the other entries by naming their IDs in `entries`, or correct the
  entry in a draft and publish that. If one of the two releases carries its own
  build, only the draft is left.
- `kraken.rollout.schedule` refuses the release that moves the entry, because
  it could not go back by itself. Publish that release directly, and use
  guarded rollouts again for the ones after it.

### Not done yet

- Player ranks. The `rank` binding has no source.
- Item, permission and cosmetic rewards. A mixed reward pays nothing.
- Transfers from a menu on a standalone proxy without a control plane.
- Custom items a player already holds keep their model without the pack. Only
  menus fall back to the plain material. Items are not handed out without the
  pack.
- Paging controls cannot be styled or placed by the author.
- A live release update does not refresh open menus (step 50 hot reload).
- Allowing an action to some players only. It needs ranks that set permission
  nodes.

## Known limits

- A reconfiguration in place (proxy switch back to configuration) is not
  detected. A server switch is expected to close the backend connection,
  which ends the scopes; this is not covered by a test yet.
- Match scopes end on a world change only. A match reset that keeps players
  in the same world does not end them.
- Notice expiry runs on a 50 ms wall-clock sweep, not on simulation ticks.
