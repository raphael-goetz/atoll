# Build in the game

You'll open a map in Minecraft, fill a small area with stone and undo
the change. An open map is called a **project**.

**You need** a Studio account with **Builder** access to your network,
[a map](maps.md) and Minecraft. A team member who manages access can
[invite you](invite-helpers.md).

## Get in

> **Careful.** Link only a character you control. Anyone playing it can
> build with your permissions. Your Studio account can move the character
> between servers and change its game mode. Use `/link remove` to unlink it.

1. In Studio, select your network. If it is missing, see
   [network access](invite-helpers.md#your-role-is-for-one-network).
2. Open **Settings** → **Developer console**.
3. Search for `build.link` and open it.
4. Choose **Review change**.
5. Choose **Apply build.link**. Stay signed in.
6. Join the network in Minecraft and type the command Studio shows in
   chat. It works once and expires in five minutes.
7. Type `/link confirm`.
8. Type `/build list` to see the maps you may open.
9. Type `/build open Castle`, replacing `Castle` with your map's name.
   The first visit starts the world and takes a few seconds.

Use quotes for spaces, as in `/build open "Old Town"`. To open another
branch, add its name, as in `/build open Castle halloween`. The default
branch is `main`.

If chat says `Link your staff account first` after an upgrade, repeat
steps 2 to 7 to replace an older link.

## Make your first edit

1. Type `/build wand`. You get a tool.
2. Left click a block for corner 1.
3. Right click a block for corner 2. The chat shows the size of the area.
4. Type `/build fill stone`.
5. Type `/build undo` to take it back.

**It worked if the area turned to stone and then went back to how it was.**
Undo skips blocks that someone has changed since your edit.

An edit of more than 32,768 blocks (a cube of 32) asks first. Read the numbers,
then type `/build confirm` within a minute, or `/build cancel`. If you start
another edit instead, the waiting one is dropped.

## Leave

Type `/build leave`. You are back in the lobby. A minute after the last builder
has left, the project closes.

Somebody who may only read the map can look around while a builder is inside.

## When your work is saved

Atoll saves the project

- every five minutes,
- when a builder types `/build save`,
- about a minute after the last builder has left,
- when the network stops.

If the server crashes, you lose what was built since the last save. Type
`/build save` after work that you do not want to do twice. The world stands
still for a moment while it is saved.

A [backup](../architecture/backups.md#what-a-generation-holds) includes saved
work. Changes since the last save are missing.

## If something does not work

| You see | Do this |
|---|---|
| `Your account may not open build projects` | Ask for the role **Builder** for this network. |
| `You may look around here, but not build` | You may read this map, but not change it. Ask somebody who manages the map. |
| `Nobody builds in this project at the moment` | Come back when a builder is inside. |
| `A region in this area is closed to you` | Choose an area that does not touch the [closed region](build-commands.md#regions-that-are-closed-to-you). |
| `This project cannot be saved because of one chunk` | Go to the place in the message and take some of the filled chests out. Then type `/build save`. |
| The project does not open, and Atoll names `build.abandon` | Follow [Recover a build project](build-recovery.md). |

## Next

- [Use build commands](build-commands.md) explains how to copy a tower or mix blocks.
- [Recover a build project](build-recovery.md) helps if the last save failed.
