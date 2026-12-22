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

Step 40 covers CT-035, CT-036 and GM-025 as far as listed below.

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
runtime ignores events for older revisions. `open_menu` actions open the other
menu's first page, unless the viewer closed the window meanwhile. Operation, game event, kit and reward actions are logged and
not dispatched yet.

Text can use the viewer bindings a server knows itself. They are read whenever
a page is rendered: on opening and on every page switch, not while a page
stays open.

| Binding | Value |
| --- | --- |
| `player` | Profile name |
| `spectator` | Whether the viewer is in spectator mode |
| `server_online` | Players on this server, the viewer included |
| `time` | UTC wall clock as `HH:MM` |

A page that uses another binding of the catalog (`online`, `group_online`,
`server`, `group`, `rank`, `queue_position`, `maintenance`) does not open. The
instance log names the field.

A menu with several pages gets arrows to the neighbouring pages in the last
row: previous at the left, next at the right, each in the free slot closest to
its corner. Authored slots are never covered. A last row without room gets one
more row below it, which a page background drawn for the authored row count does
not cover. With all six rows full the arrow is left out and logged.
The arrows are vanilla items, so they work without the pack. Their names use
the client's own translation of "Next Page" and the page number, so they follow
the client's language and not a locale given to `menu.open`.

`menu.open` (menu, page, optional locale) and `menu.close`
(`crates/atoll-ops/src/menu_live.rs`) queue reserved console lines
(`atoll:menu `) with the console permission, like `hud.show`.

`kraken.schema.install_interactions` installs the `atoll.menu` and `atoll.npc`
schemas with the default viewer bindings and action catalog on a running host,
so menu drafts can be created there (item icons also need
`kraken.schema.install_packs`). Repeating it changes nothing. A differing
registered version is a conflict.

### Not done yet

- Bindings from outside this server (network and group counts, names, rank,
  queue position, maintenance) and refreshing bound text in an open page.
- Paging controls cannot be styled or placed by the author.
- Dispatch of operation, game event, kit and reward actions.
- A live release update does not refresh open menus (step 50 hot reload).
- The default action catalog grants no action permissions, so menus created
  after `kraken.schema.install_builtins` can only hold decorative slots until
  the network's catalog is configured.
- Managed servers declare no resource packs to the content SDK, so a release
  with items (and so with menus) is not staged on them yet. The managed menu
  path has no end-to-end test for that reason.
- Fallback item representations for viewers without the pack (CT-022).

## Known limits

- A reconfiguration in place (proxy switch back to configuration) is not
  detected. A server switch is expected to close the backend connection,
  which ends the scopes; this is not covered by a test yet.
- Match scopes end on a world change only. A match reset that keeps players
  in the same world does not end them.
- Notice expiry runs on a 50 ms wall-clock sweep, not on simulation ticks.
