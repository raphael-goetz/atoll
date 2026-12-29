# Build in the game

At the end, you stand in a map of your network, mark an area and change it with
one command. You need an account for Studio, a map in **Maps**, and Minecraft.
Any network started with `atoll up` can do this.

An open map is called a **project** here. Every edit that you make with a
command can be undone.

## Get in

1. Get the right to build. Somebody who manages the team opens **Settings**,
   **Team**, then **Manage access** in the menu of your row. They give you the
   role **Builder** and choose the network, or **All networks** if there is only
   one.
2. Create a code for your character. In Studio, open **Settings**, **Developer
   console**, search for `build.link` and open it. Choose **Review change** and
   confirm. The result shows a command. If Studio asks for a network, see [If
   Studio asks for a network](invite-helpers.md#your-role-is-for-one-network).
3. Join the network and type that command in the chat. It works once and for
   five minutes.
4. Type `/link confirm`.
5. Type `/build list` to see the maps you may open.
6. Type `/build open Castle`, with the name of your map. A name with spaces
   needs quotes: `/build open "Old Town"`. `/build open Castle halloween` opens
   the branch `halloween`. Without a branch you get `main`.

The first visit starts the world and takes a few seconds.

**Link only a character that nobody else uses.** Whoever plays it builds with
your rights, and your account can move the character to another server and
change its game mode. `/link remove` ends the link.

If you see `Link your staff account first` although you linked it before, the
link is from an older version of Atoll. Repeat steps 2 to 4.

## Make your first edit

1. Type `/build wand`. You get a tool.
2. Left click a block for corner 1.
3. Right click a block for corner 2. The chat shows the size of the area.
4. Type `/build fill stone`.
5. Type `/build undo` to take it back.

[Build commands](build-commands.md) has all the others: copy and paste, balls
and columns, mixed blocks, and items such as furniture.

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

A [backup](../architecture/backups.md#what-a-generation-holds) holds every saved
state. It does not hold what you built after the last save.

## If something does not work

| You see | Do this |
|---|---|
| `Your account may not open build projects` | Ask for the role **Builder** for this network. |
| `You may look around here, but not build` | You may read this map, but not change it. Ask somebody who manages the map. |
| `Nobody builds in this project at the moment` | Come back when a builder is inside. |
| `A region in this area is closed to you` | Choose an area that does not touch the [closed region](build-commands.md#regions-that-are-closed-to-you). |
| `This project cannot be saved because of one chunk` | Go to the place in the message and take some of the filled chests out. Then type `/build save`. |
| The project does not open, and Atoll names `build.abandon` | Follow [Recover a build project](build-recovery.md). |
