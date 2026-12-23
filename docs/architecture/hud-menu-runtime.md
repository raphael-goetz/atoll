# HUD and menu runtime

Step 39B delivers the HUD layouts from part A
([fonts and HUD layout](../development/fonts-and-hud.md)) to players. The
pure layout in `crates/atoll-content/src/hud/layout.rs` decides every line.
The [engine adapter](../../crates/atoll-pumpkin/src/hud.rs) owns handles,
scopes, expiry and restoration and sends vanilla packets. The boundaries
follow [CT-034](../requirements/content.md) and GM-023 in
[gameplay](../requirements/gameplay.md). Menus (step 40, CT-035, CT-036,
GM-025) follow in [Menus](#menus).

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

## Menus

Step 40 covers CT-035, CT-036 and GM-025 as far as listed below. The first
table is for people who build a network. The sections after it describe the
implementation.

### What works and what does not

| You want | State |
| --- | --- |
| Show a menu with icons, names and several pages | Works. Nobody can take or move the icons. |
| Open a menu for a player from the console, the CLI or an AI tool | Works with `menu.open`. |
| Open a menu when a player uses an item | Works. List the item in the menu's `opened_by`. |
| Let only some players use the item | Works. Set the item's `permission` node. |
| A click that opens another menu | Works. |
| A click that tells the running game something | Works while the player is in a match whose build is the one the release names. |
| Show the player's name, players on this server, the time | Works. An open page updates by itself, at most once a second. |
| Show players in the whole network or in a group, the server's or group's name, maintenance | Does not work. A server is not told these values. A page that uses one does not open. |
| Send a player to another server with a click | Does not work. A server has no way to ask the proxy for it. |
| Run an Atoll operation with a click | Does not work. A server has no way to ask the control plane for it. |
| Give a kit or a reward with a click | Does not work. Kits and rewards cannot be set up on a host yet. |
| Use a menu from a published release on a managed server | Does not work yet, see [Not done yet](#not-done-yet). |

A click whose action does not work or is not allowed changes nothing for the
player. The server log says why.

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
the localized title. Each clickable slot uses its index as the action ID. The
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
| `transfer`, `run_operation`, `give_kit`, `give_reward` | Refused with a log line that names the action |

A game event needs a running match with the viewer in it. That match must run
the exact component of the release's game entry, and the entry must declare the
event. The game receives `signal(name, payload)`. The payload is the player's
handle in that match as a decimal number, the same `PlayerId` that
`player_joined` reported.

Two engine permission nodes are checked at every click and item use. Both are
granted by default and can be denied per player.

| Node | Covers |
| --- | --- |
| `atoll:menu.open` | Opening a menu with an item or the `open_menu` action. `menu.open` from an operator is not affected. |
| `atoll:menu.emit` | The `emit_event` action |

Writing a menu with `open_menu` or `emit_event` needs only `cms.write`, which
the built-in developer and admin roles have. The other actions need grants no
built-in role has, so a fresh installation refuses them when the menu is saved.

### Bound text

Text can use the viewer bindings a server knows itself.

| Binding | Value |
| --- | --- |
| `player` | Profile name |
| `spectator` | Whether the viewer is in spectator mode |
| `server_online` | Players on this server, the viewer included |
| `time` | UTC wall clock as `HH:MM` |

The values are read when a page opens or is turned, and once a second while it
stays open. The window is updated only when a shown text changed, so a viewer
gets at most one such update a second. A click made just before an update still
counts if the update left the actions of the page and its title unchanged. A
click that ran an action makes every earlier state invalid, so repeating it
does nothing. A changed title reopens the window, because the client cannot retitle
one, and moves the mouse pointer to the middle. Prefer changing values in
labels.

A page that uses another binding of the catalog (`online`, `group_online`,
`server`, `group`, `rank`, `queue_position`, `maintenance`) does not open. The
instance log names the field. The launch data of a server holds an instance ID,
limits and the release, but no name, no group and no network state.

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

### Operator commands

`menu.open` (menu, page, optional locale) and `menu.close`
(`crates/atoll-ops/src/menu_live.rs`) queue reserved console lines
(`atoll:menu `) with the console permission, like `hud.show`.

`kraken.schema.install_interactions` installs the `atoll.menu` and `atoll.npc`
schemas with the default viewer bindings and action catalog on a running host,
so menu drafts can be created there (item icons also need
`kraken.schema.install_packs`). In Studio it is **Install menu and NPC
schemas** in the content explorer of Kraken CMS. Repeating it changes nothing. A differing
registered version is a conflict.

### Not done yet

- Bindings from outside this server (network and group counts, names, rank,
  queue position, maintenance).
- Paging controls cannot be styled or placed by the author.
- Dispatch of operation, transfer, kit and reward actions.
- `atoll.game` entries have no install operation, so a menu with `emit_event`
  can only be created on a host whose Rust code registers all built-in schemas.
- A live release update does not refresh open menus (step 50 hot reload).
- Hosts that installed `atoll.menu` version 1 before `opened_by` and the new
  default grants existed keep the old schema. Installing again is a conflict.
- Managed servers declare no resource packs to the content SDK, so a release
  with items is not staged on them yet. Every menu has at least one icon, and
  every icon is an item, so this holds for every menu. The client runtime
  rejects the release with "declare the required packs for visual content".
- Fallback item representations for viewers without the pack (CT-022).

## Known limits

- A reconfiguration in place (proxy switch back to configuration) is not
  detected. A server switch is expected to close the backend connection,
  which ends the scopes; this is not covered by a test yet.
- Match scopes end on a world change only. A match reset that keeps players
  in the same world does not end them.
- Notice expiry runs on a 50 ms wall-clock sweep, not on simulation ticks.
