# Menus that reach the whole network

A menu can show how many players are online, move a player to another group,
start an operation and hand out a kit. You need an account with the `admin`
or `owner` role. How it works inside is described in
[HUD and menu runtime](../architecture/hud-menu-runtime.md#actions).

## Set it up

1. In Studio, open the content explorer of Kraken CMS and install the pack
   schemas, the menu and NPC schemas, and the game, kit and network schemas.
2. Create a network settings entry. Its `routes` give each destination a
   name: `{"routes": {"arcade": "grp_…"}}`. The group ID is in the group
   list.
3. Create an item for the icons and, if you want one, a kit that contains it.
   Set `cooldown_seconds` in the kit to make players wait between two kits.
4. Create the menu. These are typical slots:

   | Slot | Setting |
   | --- | --- |
   | Players online | Label `<online:int> online`, no action |
   | Go to the arcade | Action `transfer` with the network settings entry and the route `arcade` |
   | Start a server | Action `run_operation` with `group.scale` and `{"replicas": 1}` |
   | Starter kit | Action `give_kit` with the kit |

5. Publish the draft. The lobby restarts with the new release.

## Approve an operation

An operation in a menu does nothing until you approve it. Run
`menu.actions.approve` and confirm it, for example with the input shown under
[Operations](../architecture/hud-menu-runtime.md#operations). Fix every value
that players must not choose. `menu.actions.list` shows what is approved,
`menu.actions.revoke` takes it back at once.

Every run is in the audit log under the actor `menu-actions`, with the
player, the menu slot and the release.

## If something does not work

| You see | Reason |
| --- | --- |
| A dash instead of a number | The server has no current values. They come a few seconds after it starts. |
| This action is not enabled on this network. | The operation is not approved, the menu asks for a value outside the approved limits, or the change needs a confirmation by staff. |
| This destination is not available right now. | The group has no ready server, or the route names a group that does not exist. |
| You are not allowed to do that. | The player was denied the action's permission node. |
| This kit needs the server resource pack. | An item of the kit has its own model and the player declined the pack. |
