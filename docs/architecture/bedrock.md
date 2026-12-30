# Bedrock on an Atoll network

A phone, tablet or Windows player should be able to add a server by address,
join a Java friend and change games without reconnecting. Consoles have no
supported way to add a server by address. Atoll does not offer a workaround.

[ADR-0015](../adr/0015-native-bedrock.md) records the decision. A dash means
a passing Bedrock bot test for the whole row has yet to be recorded. A check
needs a test name and a path so another contributor can repeat it.

| What the player or operator can do | Verified | Bot test |
| --- | --- | --- |
| Join by address and sign in | — | — |
| See the name, player count and picture on the server list | — | — |
| Walk in the lobby and see a Java player who can see them too | — | — |
| Visit a second server and return on the same connection | — | — |
| Wait for a place, see the queue move and cancel | — | — |
| Join a party and move together | — | — |
| See figures and read signs | — | — |
| Open and use menus | — | — |
| Move items and use them with a click | — | — |
| Place and break blocks | — | — |
| Place and use furniture | — | — |
| See creatures move and play animations | — | — |
| Read the sidebar, bars and titles | — | — |
| Hear sounds and music | — | — |
| Watch scenes with a moving camera | — | — |
| Chat with masking, mute and reporting | — | — |
| Ask for support and receive a reply | — | — |
| Read messages in the chosen language | — | — |
| See player skins in both directions | — | — |
| Play all four games and Ghost House in mixed rounds | — | — |
| Watch as a spectator | — | — |
| Receive and apply a pack | — | — |
| Enforce bans across linked accounts | — | — |
| See the edition, address and counts in Studio | — | — |
| Update and restart servers without losing players | — | — |

## Connection plan

The optional listener belongs to the proxy. The usual Bedrock port is 19132
for TCP signalling and UDP game traffic. The server identity key needs to
survive restarts, moves and backup restores. Without a trusted certificate
the client may ask the player to trust that key. Public play requires Xbox
sign-in. Unverified play is restricted to local development.

The proxy owns the public connection for the entire visit. Only the game
server changes. Each destination checks the same reservation, session epoch
and server generation as a Java join. A refused move leaves the original
server playable. If that server dies, the proxy tries eligible lobbies and
then its own waiting room. The proxy must be able to keep a player there
without starting a game server.
