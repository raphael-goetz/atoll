# Let Bedrock players join

Friends on phones, tablets and Windows can join the same lobby as Java
players. Use Minecraft Bedrock 26.70 or 26.71 and sign in to Xbox. Each
player needs permission to play multiplayer. Console editions have no
**Add Server** button for a custom address. Split-screen play is unsupported.

## Try it on your Wi-Fi

1. [Start Atoll](quickstart.md) with `atoll up`. Leave the terminal open.
   The computer needs internet access to check Xbox accounts.
2. In Studio open **Settings → Joining**. Check [who can join](who-can-join.md)
   before opening the network. The **Owner**, **Administrator** and
   **Developer** roles can change this setting.
3. Turn on **Bedrock**. It starts off. Wait for Studio to say it is
   listening. If several addresses appear, use the computer's Wi-Fi address.
4. On the same Wi-Fi, open Minecraft and choose **Play → Servers → Add Server**.
   Pick a name. Enter the address and port in their separate fields, save
   and join. Allow local network access if the phone asks.
5. The first time, Minecraft may ask whether to trust this server.
   Check the address with the owner before accepting.

You can leave Java and Studio local. The Bedrock switch opens its own
port on the computer's IPv4 interfaces. With `--offline-dev`, only this
computer can join. A phone cannot use that mode.

Changes take effect while people play. Turning Bedrock off stops new joins.
Existing players stay connected. Their UDP port closes when the last one
leaves. A player who disconnects will need the switch back on to rejoin.

## Invite somebody outside your home

In **More options**, enter your router's public IPv4 address. Leave it empty
for a local test. Allow the same port through the computer's firewall and
forward **both TCP and UDP** on the router to that port on this computer.
The default is **19132**. TCP starts the join and UDP carries the game.
Keep Studio and the game servers behind the proxy private.

Give friends the public address and port shown by Studio. Ask somebody
outside your Wi-Fi to try it. Studio checks whether Atoll opened both sockets.
It cannot test the router, the firewall or an internet provider's shared
address. Some routers cannot reach their own public address from inside.

## What players will notice

Bedrock names start with a dot. A space becomes an underscore. For example,
invite `.Sea_Otter` for the Xbox name `Sea Otter`. You can change the name
mark under **More options**. It does not change the player's account.

Players can walk together and move between compatible game servers without
signing in again. If a server uses different block or item numbers, Minecraft
reconnects to the proxy to load them. Custom packs, skins, menus and scenery
can look different or be missing. If the network offers a resource pack,
accept it to see the network's artwork. Declining a required pack stops
the join. A direct Bedrock server entry carries the name and player count.
It has no field for the Java server picture.

The same chat filter, mutes and message limits apply to both editions.
Type `/` to see commands. Use `/msg <player> <message>` for private chat,
`/report <player> <reason>` to report a problem and `/support <message>` to
contact staff. The live **Players** list shows the edition beside each
player's location. [Bedrock support](../architecture/bedrock.md) lists
the features covered by tests.

## Link your two game accounts

Only link characters you control. A ban on either character will apply to
both. This shares no staff rights, messages, items or progress.

1. Join on both devices. Stay in the same game until you finish.
2. On Java, type `/link bans .Sea_Otter` with your marked Bedrock name.
3. Within five minutes, type `/link bans River` on Bedrock with your Java
   name. Wait for the confirmation.

Use `/link separate` on either device to cancel your request or remove
the link. A current or scheduled ban must end first. Local test characters
can only link to other local test characters.

## Play together

Friends can form a party across editions. Use `/friend request <name>`
and have the other player answer with `/friend accept <name>`. Remember
the name mark when inviting a Bedrock player.

1. The leader uses `/party create` and then `/party invite <name>`.
2. The invited player types `/party accept` followed by a space. Choose
   the code from the Bedrock suggestions or copy it from the invitation.
3. Check `/party list` to see who is leading. Use `/party chat <message>`
   to talk to the group.

When the leader moves between lobbies or games waiting to start, friends
can follow automatically if there is space and their settings allow it.
Players already in a queue, watching a game or playing a round stay put.

## If joining stops

Look under **Bedrock** for the most recent failed attempts. Studio keeps
the last eight in memory until Atoll stops. The proxy logs one timing line
per join request. Compare the time and step with the message on the device.

| What happened | What to check |
| --- | --- |
| The switch is on but there is no address | Read the status. Check the port, internet access and the identity key. |
| No server name or join attempt appears | Check the address, the TCP port, local network permission and guest Wi-Fi isolation. |
| The offer got an answer and the game did not connect | Check the trust prompt and UDP on the same port. |
| Sign-in failed | Check Xbox sign-in, multiplayer permissions and the clock on both devices. |
| Minecraft is older or newer | Use a [supported stable release](https://mojang.github.io/bedrock-protocol-docs/changelog/). Preview builds can use different packets. |
| The world did not open | Record the last confirmed step, its time, the game version and the exact message. Leave account and network details out. |

## Keep the server identity

The first start creates `proxy/bedrock.key` inside Atoll's data folder.
Keep it private. [Backup and restore](backups.md) include it. To move to
another computer, restore the latest backup before starting the new host,
or stop Atoll and move the entire data folder. Check the address again.

If the key is damaged, Atoll leaves it in place and keeps Bedrock closed.
Restore the original key. If the file is lost and no backup survives, the
next start creates a different identity. Tell friends to expect a new trust
prompt. If the prompt comes as a surprise, stop and check with the owner.

## From the terminal

[Sign in](terminal.md#sign-in-and-run-an-operation) and replace `<id>` with
the network ID. Set `enabled` to `false` to stop new joins. A switch on its
own preserves the saved port, name mark and public address.

```sh
atoll ops call network.bedrock.set --review --scope '{"network":"<id>"}' --input '{"enabled":true}'
atoll ops call network.bedrock.get --scope '{"network":"<id>"}' --input '{}'
```

Studio, REST, MCP and the terminal use the same operations. Both require
`network.write`. A person confirms a change before it is applied. The audit
log records who changed the setting. The live switch controls the proxy
started by `atoll up`. A [standalone proxy](../architecture/bedrock.md#listener)
has its own configuration.
