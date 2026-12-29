# If you know Paper

Paper and Velocity plugin JARs don't run in Atoll. That's a design choice.
Many jobs you use plugins for are built in. Check which parts of your
network you can bring over and when to keep Paper.

**You need** a list of the jobs your plugins do. To try a world, use a
[separate Atoll installation](quickstart.md) and a copy of the world.

## Check your plugin list

Atoll's proxy does the job you know from Velocity. Players join one address
and move between servers. Run `atoll up` to start the proxy, a lobby and
Studio, where you manage both.

| You used a plugin for | In Atoll | Read more |
| --- | --- | --- |
| Ranks and rights | Give staff roles like **Builder** in **Settings** under **Team**. These don't give players ranks like VIP. | [Invite helpers](invite-helpers.md) |
| Chat rules | Set up filters to mask messages. A new network starts with no filter rules. | [Chat rules](moderation.md) |
| Reports and bans | Players type `/report <player> <reason>`. Moderators can ban from the **Inbox** under **Players**. | [Moderation](moderation.md) |
| Parties and friends | Try `/friend request <name>`, `/party create` and `/party invite <name>`. | [Player commands](../../crates/atoll-proxy/README.md#player-social-commands) |
| Queues and game rooms | Open a game in **Games**. Each party member joins the waiting room separately with `/play`. | [The lobby](lobby.md) |
| Custom items | Choose a base item, give it a picture or model and publish it in **Content**. Atoll builds the resource pack. | [Publish an item](publish-content.md) |
| Mobs | Use a Blockbench model and choose health, goals and drops. | [Publish a mob](publish-creature.md) |
| Menus | Make a chest menu with clickable icons. A click can give a kit or send a player to a game. | [Lobby menus](menu-actions.md) |
| Scoreboard or HUD | Use `hud.show` to show a published HUD on a player's sidebar or action bar. | [HUD controls](../architecture/hud-menu-runtime.md#managed-servers-and-operations) |
| World editing | In a build project, select with `/build wand`, fill, copy, paste and undo. | [Build commands](build-commands.md) |
| Backups | On **Home**, choose **Set up backups**. Save the recovery key before you start the schedule. | [Backups](backups.md) |
| Discord | Send report alerts to a channel. Set up account linking separately for `/link discord`. | [Alerts](notifications.md) and [linking](discord.md) |

## Write your own rules

To change team sizes or a time limit, check **Rules** in your game first.
For a new way to win, start from a template and write your rules in Rust
with the Atoll game SDK. Compile them to WebAssembly on your computer.
Each match runs its own copy with the rights you give it.

[Write game rules](game-rules.md) shows how to build and test with bots.
You'll need to rewrite any rules that depend on the Paper API.

## Bring a world

Try a familiar build like your old spawn. Atoll imports terrain and
buildings from a Java world in Anvil format as a map you can edit.

1. Stop the old server before you copy the world. Keep the original safe.
   [Remove private player data](../architecture/privacy.md#before-uploading-a-map)
   from the copy. Check signs and books too.
2. Zip one world with `level.dat` at the top or inside the only folder.
   The limit is 1 GiB both zipped and unpacked, with at most 32,768 entries.
3. In **Maps**, choose **New map**, then **Upload a world**. Select the ZIP,
   name the map and choose **Import world**. Keep the page open until you
   see **Return to maps**.
4. [Open the map in Minecraft](building.md). Check a familiar building,
   a chest and the edge of the terrain.

Player save files, server settings and plugin code stay behind. A custom
item in a chest loses any special behaviour its plugin gave it. If the
world lacks the information needed to generate more terrain, you may find
only air beyond the chunks you brought over.

**It worked if you can visit your old spawn in the new map.**

## When to keep Paper

Keep Paper for a large survival world that depends on plugins, or if you
need the Nether or the End. Atoll runs only the Overworld. If Bedrock
players join through a bridge, keep that setup too. Atoll accepts Java
Edition clients only.

For the numbers, see the [measured comparison with Paper and
Velocity](../architecture/performance.md#atoll-against-paper-and-velocity).

## Next

- [Add a map](maps.md) or start with an empty sky.
- [Make a game](make-a-game.md) from a template.
