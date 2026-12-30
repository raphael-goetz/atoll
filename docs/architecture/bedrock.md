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
| Walk in the lobby and see a Java player who can see them too | ✅ | `bedrock_walks_past_java_and_returns_on_the_same_connection` in [`proxy/bedrock.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs) |
| Visit a second server and return on the same connection | ✅ | `bedrock_walks_past_java_and_returns_on_the_same_connection` in [`proxy/bedrock.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs) |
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

### Edge checks awaiting CI

- Join by address and sign in: [`bedrock_walks_past_java_and_returns_on_the_same_connection`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs)
  connects both editions by address and checks distinct live accounts and sessions.
  The bot uses loopback sign-in. [`binds_the_issuer_transport_and_client_data_to_the_same_key`](../../crates/atoll-wire/src/bedrock/login/tests.rs)
  checks a signed login against a local issuer, including an XUID-preserving rename.
  A live Xbox sign-in through the public endpoint is still unverified.

- Server list name, count and picture: [`bedrock_walks_past_java_and_returns_on_the_same_connection`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs)
  checks the name, capacity and count before and after the mixed pair joins.
  [Mojang's direct server response](https://mojang.github.io/bedrock-protocol-docs/guides/nether-net-onboarding-guide/)
  defines no picture field. The Java icon does not reach that list. This part remains open.

- Ask for support and receive a reply: [`bedrock_support_follows_the_player_and_stays_private_from_java`](../../crates/atoll-testkit/tests/all/proxy/bedrock/support.rs)
  opens a ticket from Bedrock, moves both players and checks the staff reply,
  acknowledgement and history. The Java namesake has no conversation and
  neither player sees the staff note.

- Read messages in the chosen language: [`german_bedrock_and_english_java_keep_their_language_across_moves`](../../crates/atoll-testkit/tests/all/proxy/bedrock/support.rs)
  asks for the same instructions in the lobby, in another world and back.
  [`live_lines_keep_their_ids_and_each_players_language`](../../crates/atoll-testkit/tests/all/bedrock/screens.rs)
  also checks localized in-game text on both clients.

- See edition, address and counts in Studio: [`both_editions_share_filters_private_messages_reports_and_support`](../../crates/atoll/tests/up/bedrock_chat.rs)
  joins through the address returned to Studio and checks both live editions,
  totals beyond page one and filtered counts. Studio's render tests
  [`studio_only_offers_the_join_address_and_port_while_listening`](../../crates/atoll-studio/src/settings/joining/bedrock.rs)
  and [`studio_shows_the_live_edition_and_totals_beyond_the_visible_page`](../../crates/atoll-studio/src/players_board.rs)
  check the Joining and Players views. The address is the server's join address.

- Update and restart without losing players: [`bedrock_and_java_stay_through_an_update_and_a_lobby_restart`](../../crates/atoll/tests/up/bedrock_rollout.rs)
  publishes a compatible message release, stops the only lobby and brings it
  back. Both sockets must stay open, regain seats for the same accounts and see
  each other move. This covers game servers. Restarting the proxy
  itself closes its connections. Changed item or block tables require a rejoin.

- Enforce bans across linked accounts: [`a_ban_follows_a_mutual_account_link_on_both_connections_and_rejoin`](../../crates/atoll/tests/up/bedrock_chat.rs)
  links a Java and a Bedrock character, bans the Bedrock account and checks
  both disconnects and both refused returns. A Java namesake on the same
  address stays in play. [`linked_bans_survive_replay_but_do_not_share_warnings_or_outlive_revocation`](../../crates/atoll-moderation/src/feed.rs)
  checks delayed enforcement, reopening the cache and lifting the ban.
  [`sharing_bans_needs_both_current_connections_and_never_uses_an_old_offer`](../../crates/atoll-auth/src/players/sessions.rs)
  checks that moving before consent invalidates the request.

## Connection plan

The optional listener belongs to the proxy. The usual Bedrock port is 19132
for TCP signalling and UDP game traffic. The server identity key needs to
survive restarts, moves and backup restores. Without a trusted certificate
the client may ask the player to trust that key. Public play requires Xbox
sign-in. Unverified play is restricted to local development.

The proxy keeps the public connection open across compatible worlds.
Each destination checks the same reservation, session epoch
and server generation as a Java join. A refused move leaves the original
server playable. If that server dies, the proxy tries eligible lobbies and
then its own waiting room. The proxy must be able to keep a player there
without starting a game server.

## Listener

For `atoll up`, use [Settings → Joining](../guide/let-bedrock-players-join.md).
The network operations `network.bedrock.get` and `network.bedrock.set`
share the `network.write` grant. Changes reach the proxy through committed
events. The switch starts off. A checked host listens on IPv4 interfaces,
an unchecked one on loopback. The backup includes `proxy/bedrock.key`.
Closing access stops signalling. Existing sessions keep their own UDP
routes until they leave. A reload that needs a fresh connection cannot
start while the endpoint is closed.

See the [join review](bedrock-join.md) for packet order, version differences,
diagnostics and the checks that still need a retail client.

A standalone proxy leaves Bedrock off when `[proxy.bedrock]` is absent. Adding the
section selects a loopback listener by default. To accept public players,
keep online mode on, set `listen` to the public bind address and forward
both TCP and UDP on the same port. Set `external_ip` when the address
advertised to players differs from the local address. Retain the private
file named by `identity_key` (default `data/bedrock.key`) in protected
backups. It is separate from the forwarding secret.

If the standalone proxy cannot open Bedrock or fetch the Xbox keys, Java
stays available. The proxy logs the problem and retries after five seconds.
The listener allows 128 pending requests, up to four at once and 16 starts
per second from one address. Players behind the same router share those
limits. A pending offer expires even if the player never opens the game
channels. Up to eight sign-ins run at once. Others wait within their login
deadline. When `max_connections` exceeds one, Bedrock can use all but one
of those slots so Java can still answer a status request or accept a login.

Draining stops new offers and keeps existing players connected.
The proxy checks the Xbox identity and binds the signed client
data to the key in the offer. A verified XUID identifies the player even
after a rename. Local offline players have a separate ID range. The default
name mark is `.`. Changing `username_prefix` changes the displayed name only.

## Private connection

The destination must accept managed reservations. A Java-only Velocity
backend cannot take a Bedrock player. The existing handoff authenticates
the instance, generation and seat on the same private TCP stream. A zero
byte after that offer selects the Bedrock link. A valid Java frame always
has a positive length.

Both ends contribute a fresh challenge. The server proves that it knows
the forwarding key before the proxy sends the player's profile. The proxy
authenticates the header and both sides authenticate each length-bounded
packet with HMAC-SHA256, binding it to the header, direction and sequence
number. This provides integrity on a trusted network. It does not encrypt
the link. The header includes the account, marked name, verification
status, client address, signed client data (including language, device and
skin), seat epoch, expiry and spectator role. Login tokens stay at the edge.

The game uses the configured player limit, view and simulation distances
for forwarded players. The proxy accepts at most 256 KiB per play input.
Each game client can queue at most 4 MiB of Bedrock input, including a
charge per packet, and at most 4,096 packets. An oversized input or a
kick for a bad packet ends that visit. If the destination stalls after
the dimension change or sends a world packet that cannot be framed for
the client, the proxy tries another lobby.

| State | Where it lives and why |
| --- | --- |
| Player entity number | The proxy assigns a positive number in the upper half of the signed 32-bit range. Each destination must use that same number for both the unique ID and the runtime ID. The proxy checks the number in the opening world packet before leaving the old world. |
| Block and item numbers | The first world supplies both tables. The proxy remembers their separate fingerprints and sends them to each destination. A matching pair lets packets pass unchanged. A change to either table requires a fresh connection. |
| Dimension | The header gives the last dimension sent to the client, or none on first join. The proxy compares it with the destination spawn. A move within one dimension goes through an empty, different dimension and needs two acknowledgements from the player's own entity. |
| Windows, forms, boss bars, sidebar and effects | The proxy tracks the IDs the client actually saw. It closes the old UI and removes effects before changing dimensions. These IDs belong to the old world and never go to the new server. |
| Other actors and player list | The proxy removes tracked actors and list entries, resets time and weather and drops old input up to the dimension acknowledgement. The next world supplies its own actors and terrain. |

The waiting room uses the same entity number and registries as a game
server. It supplies a small area of empty sky, exchanges live connection
checks and uses the ordinary queue. For a first join it uses the configured
lobby pack or the release shared by all listed lobbies. If no such release
exists, it starts with built-in tables.

## Chat

Both editions join the same chat service. The proxy accepts literal player
text and external commands, discards any claimed sender or filter result
and applies the same length limits, audience, filter, mute, quota and
reporting rules. A listener without the chat service drops Bedrock chat.
No player chat or command reaches the private game stream. The proxy
sends the approved display as player text and sends notices separately.
A local Xbox sender's verified ID accompanies the display. Java senders
and messages relayed from another proxy have no Xbox ID attached.

Minecraft receives a command list after the seat is established. Player
arguments use the client's visible targets. Social actions, pending party
invitations and reachable game names use dynamic choices. Only the recipient
gets suggestions for an invitation. The proxy checks each command against the
current session. The live directory reports the edition and counts before
pagination. Visit history does not retain edition.

The [mixed party scenario](../../crates/atoll-testkit/tests/all/proxy/bedrock/party.rs)
requests one move per leg, for the current leader. The other player follows
through the existing [social policy](../../crates/atoll-proxy/README.md#player-social-commands).
It checks both players' identities, new sessions, seats and movement in the
waiting game and after a change of leader on the way home.

## Joining a game server

The managed listener verifies the signed seat and profile together. It
reserves the player's entity number through the final save, so a quick
return cannot read the previous visit's data too early. Pumpkin checks
local admission before replying with its signed table fingerprints. A
matching destination sends its opening world packet before the proxy
leaves the old world. The seat becomes occupied only after the new server
confirms that the player initialized. A timeout cannot confirm arrival.

If either table differs, the destination stops before creating a player.
The proxy asks the client to reload the world at the same public IP and
port. It uses `external_ip` when configured, otherwise the address that
accepted the connection. A game server cannot choose a redirect address.

For 30 seconds the same listener remembers the intended server generation,
role and original routing host for that account. The next sign-in consumes
this route once. The proxy checks access again and requests a new seat.
If the destination has gone away or filled up, ordinary login routing
applies. A failed transfer does not report a successful move. Draining
listeners and follow requests tied to the old session cannot start a reload.
Changing only the name mark keeps the return route. Once the old visit
releases its seat and registration, its closing socket no longer occupies
the slot needed for the return.

Both fingerprints cover Pumpkin's built-in data, the private index and the
Bedrock ZIP. The proxy uses the [same release selection](bedrock-pack.md#delivery-and-integrity)
as Java. On first entry the destination waits for the pack decision before
creating the player. It requests a verified copy of the index over the
private connection only when needed. A matching destination can reuse the
decision without another download. A required offer cannot reuse a refusal.

## Checks

The Engine job includes the [mixed proxy scenarios](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs),
[pack, inventory and block scenarios](../../crates/atoll-testkit/tests/all/proxy/bedrock/resources.rs)
and [queue, stalled move and table change scenarios](../../crates/atoll-testkit/tests/all/proxy/bedrock/rejoin.rs).
Use `cargo test -p atoll-testkit --test all proxy::bedrock` to run this group.
Two embedded servers exercise ordinary moves. Two small signed peers
simulate builds with different tables for the reload check.

The [paired screen scenarios](../../crates/atoll-testkit/tests/all/bedrock/screens.rs)
compare Java and Bedrock menus, HUD updates, sounds, camera movement and
published pictures. Run `cargo test -p atoll-testkit --test all bedrock::screens`.
See [menus and stock client limits](bedrock-pack.md#menus) for the selection
rule and the checks that still need a phone.
