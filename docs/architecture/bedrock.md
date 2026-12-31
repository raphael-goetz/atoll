# Bedrock on an Atoll network

A phone, tablet or Windows player should be able to add a server by address,
join a Java friend and change games without reconnecting. Consoles have no
supported way to add a server by address. Atoll does not offer a workaround.

[ADR-0016](../adr/0016-native-bedrock.md) records the decision. A check needs
a passing test for the whole row, with its name and path so another
contributor can repeat it. The named tests all passed on GitHub on
31 December 2026 (run 52960958017), except the one for commands of parts,
which is newer and has only passed on a development machine. A dash means
that a part is still unproven, and the last column says which one. The
sections below describe what the tests check.

So far only bots have joined. A real phone has not joined yet, so nobody has
checked how a device draws or plays any of this.

| What the player or operator can do | Verified | Tests, or what is missing |
| --- | --- | --- |
| Join by address and sign in | — | Missing: a sign-in with a real Xbox account |
| See the name, player count and picture on the server list | — | Missing: the picture. Bedrock's server list has no field for one |
| Walk in the lobby and see a Java player who can see them too | ✅ | `bedrock_walks_past_java_and_returns_on_the_same_connection` in [`proxy/bedrock.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs) |
| Visit a second server and return on the same connection | ✅ | `bedrock_walks_past_java_and_returns_on_the_same_connection` in [`proxy/bedrock.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs) |
| Wait for a place, see the queue move and cancel | ✅ | `bedrock_waits_for_a_lobby_and_cancels_the_ticket` in [`proxy/bedrock.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs) |
| Join a party and move together | ✅ | `bedrock_joins_a_java_party_and_leads_it_home` in [`proxy/bedrock/party.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock/party.rs) |
| See figures and read signs | ✅ | `figures_turn_and_take_the_same_dialogue_choice` and `signs_bind_each_viewers_language_name_and_count` in [`bedrock/things.rs`](../../crates/atoll-testkit/tests/all/bedrock/things.rs) |
| Open and use menus | ✅ | `open_and_use_a_chest_without_moving_icons_or_replaying_a_page` and `open_and_use_a_list_and_dismiss_only_the_current_form` in [`bedrock/screens/menus.rs`](../../crates/atoll-testkit/tests/all/bedrock/screens/menus.rs) |
| Type a command of an installed part and answer its list | ✅ | `a_player_finds_a_quest_with_a_command_and_finishes_it_in_the_lobby` in [`up/quest_lobby.rs`](../../crates/atoll/tests/up/quest_lobby.rs) |
| Move items and use them with a click | ✅ | `moved_items_keep_their_identity_and_both_clients_use_the_same_item` in [`proxy/bedrock/resources.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock/resources.rs) |
| Place and break blocks | — | Missing: ordinary blocks such as stone. The test uses a custom block |
| Place and use furniture | ✅ | `furniture_keeps_its_turn_cells_audience_and_clicks` in [`bedrock/things.rs`](../../crates/atoll-testkit/tests/all/bedrock/things.rs) |
| See creatures move and play animations | ✅ | `creature_moves_plays_clips_and_takes_side_and_top_hits` in [`bedrock/things.rs`](../../crates/atoll-testkit/tests/all/bedrock/things.rs) |
| Read the sidebar, bars and titles | ✅ | `live_lines_keep_their_ids_and_each_players_language` in [`bedrock/screens.rs`](../../crates/atoll-testkit/tests/all/bedrock/screens.rs) |
| Hear sounds and music | ✅ | `sound_at_a_block_and_music_that_follows_and_stops` in [`bedrock/screens/sounds.rs`](../../crates/atoll-testkit/tests/all/bedrock/screens/sounds.rs) |
| Watch scenes with a moving camera | ✅ | `camera_moves_and_returns_on_sneak_or_disconnect` in [`bedrock/screens/scenes.rs`](../../crates/atoll-testkit/tests/all/bedrock/screens/scenes.rs) |
| Chat with masking, mute and reporting | ✅ | `both_editions_share_filters_private_messages_reports_and_support` in [`up/bedrock_chat.rs`](../../crates/atoll/tests/up/bedrock_chat.rs) |
| Ask for support and receive a reply | ✅ | `bedrock_support_follows_the_player_and_stays_private_from_java` in [`proxy/bedrock/support.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock/support.rs) |
| Read messages in the chosen language | ✅ | `german_bedrock_and_english_java_keep_their_language_across_moves` in [`proxy/bedrock/support.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock/support.rs) |
| See player skins in both directions | — | Missing: Java players see a default look, not the Bedrock player's skin |
| Play all four games and Ghost House in mixed rounds | ✅ | `capture_bedrock_holds_the_hill_and_both_hear_the_win`, `ring_returns_both_players_between_bouts_and_scores_the_majority` and `parkour_records_both_finishers_after_the_checkpoint` in [`games/bedrock/courses.rs`](../../crates/atoll/tests/games/bedrock/courses.rs), `skirmish_counts_a_bedrock_sword_hit_on_a_java_player` in [`games/bedrock.rs`](../../crates/atoll/tests/games/bedrock.rs), `bedrock_and_java_play_ghost_house_from_the_gate_to_the_result` in [`up/ghost_house.rs`](../../crates/atoll/tests/up/ghost_house.rs) |
| Watch as a spectator | ✅ | `both_editions_can_watch_a_runner_and_return_to_play` in [`bedrock/screens/game/spectator.rs`](../../crates/atoll-testkit/tests/all/bedrock/screens/game/spectator.rs) |
| Receive and apply a pack | ✅ | `both_editions_receive_the_same_release_and_require_the_same_choice` and `the_opening_world_registers_the_same_release_for_both_players` in [`proxy/bedrock/resources.rs`](../../crates/atoll-testkit/tests/all/proxy/bedrock/resources.rs) |
| Enforce bans across linked accounts | ✅ | `a_ban_follows_a_mutual_account_link_on_both_connections_and_rejoin` in [`up/bedrock_chat.rs`](../../crates/atoll/tests/up/bedrock_chat.rs) |
| See the edition, address and counts in Studio | ✅ | `both_editions_share_filters_private_messages_reports_and_support` in [`up/bedrock_chat.rs`](../../crates/atoll/tests/up/bedrock_chat.rs), `studio_only_offers_the_join_address_and_port_while_listening` in [`joining/bedrock.rs`](../../crates/atoll-studio/src/settings/joining/bedrock.rs) and `studio_shows_the_live_edition_and_totals_beyond_the_visible_page` in [`players_board.rs`](../../crates/atoll-studio/src/players_board.rs) |
| Update and restart servers without losing players | — | Missing: an update that adds an item or a block. The test publishes a message |

## Mixed network checks

These tests run on one computer and never contact the Xbox sign-in service.

- **Join by address and sign in** — **partial**.
  [`bedrock_walks_past_java_and_returns_on_the_same_connection`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs)
  connects both editions by address and checks distinct live accounts and sessions.
  The bot uses loopback sign-in. [`binds_the_issuer_transport_and_client_data_to_the_same_key`](../../crates/atoll-wire/src/bedrock/login/tests.rs)
  checks a signed login against a local issuer, including an XUID-preserving rename.
  **Missing** — a live Xbox sign-in through the public endpoint.

- **See the name, player count and picture on the server list** — **partial**.
  [`bedrock_walks_past_java_and_returns_on_the_same_connection`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs)
  checks the name, capacity and count before and after the mixed pair joins.
  **Missing** — the picture. [Mojang's direct server response](https://mojang.github.io/bedrock-protocol-docs/guides/nether-net-onboarding-guide/)
  defines no field for it, so the Java icon does not reach that list.

- **Wait for a place, see the queue move and cancel** —
  [`bedrock_waits_for_a_lobby_and_cancels_the_ticket`](../../crates/atoll-testkit/tests/all/proxy/bedrock.rs)
  keeps two Bedrock players waiting while no lobby runs. The first one
  cancels. The second reads the move from position 2 to 1 and cancels too.

- **Chat with masking, mute and reporting** —
  [`both_editions_share_filters_private_messages_reports_and_support`](../../crates/atoll/tests/up/bedrock_chat.rs)
  masks a blocked word for both players and reports the Java player from
  Bedrock. Staff then mute the Bedrock player. Java never sees the muted line.

- **Ask for support and receive a reply** — [`bedrock_support_follows_the_player_and_stays_private_from_java`](../../crates/atoll-testkit/tests/all/proxy/bedrock/support.rs)
  opens a ticket from Bedrock, moves both players and checks the staff reply,
  acknowledgement and history. The Java namesake has no conversation and
  neither player sees the staff note.

- **Read messages in the chosen language** — [`german_bedrock_and_english_java_keep_their_language_across_moves`](../../crates/atoll-testkit/tests/all/proxy/bedrock/support.rs)
  asks for the same instructions in the lobby, in another world and back.
  [`live_lines_keep_their_ids_and_each_players_language`](../../crates/atoll-testkit/tests/all/bedrock/screens.rs)
  also checks localized in-game text on both clients.

- **See the edition, address and counts in Studio** — [`both_editions_share_filters_private_messages_reports_and_support`](../../crates/atoll/tests/up/bedrock_chat.rs)
  joins through the address returned to Studio and checks both live editions,
  totals beyond page one and filtered counts. Studio's render tests
  [`studio_only_offers_the_join_address_and_port_while_listening`](../../crates/atoll-studio/src/settings/joining/bedrock.rs)
  and [`studio_shows_the_live_edition_and_totals_beyond_the_visible_page`](../../crates/atoll-studio/src/players_board.rs)
  check the Joining and Players views. The address is the server's join address.

- **Update and restart servers without losing players** — **partial**.
  [`bedrock_and_java_stay_through_an_update_and_a_lobby_restart`](../../crates/atoll/tests/up/bedrock_rollout.rs)
  publishes a message, then stops the only lobby and brings it back. Both
  sockets must stay open, regain seats for the same accounts and see each
  other move. This covers game servers. Restarting the proxy itself closes
  its connections.
  [`changed_tables_send_the_player_back_to_the_same_proxy_and_on_to_the_game`](../../crates/atoll-testkit/tests/all/proxy/bedrock/rejoin.rs)
  moves a player to a server with other item and block tables. The client
  reconnects once and arrives there as the same player.
  **Missing** — an update that adds an item or a block while a Bedrock
  player is online.

- **Enforce bans across linked accounts** — [`a_ban_follows_a_mutual_account_link_on_both_connections_and_rejoin`](../../crates/atoll/tests/up/bedrock_chat.rs)
  links a Java and a Bedrock character, bans the Bedrock account and checks
  both disconnects and both refused returns. A Java namesake on the same
  address stays in play. [`linked_bans_survive_replay_but_do_not_share_warnings_or_outlive_revocation`](../../crates/atoll-moderation/src/feed.rs)
  checks delayed enforcement, reopening the cache and lifting the ban.
  [`sharing_bans_needs_both_current_connections_and_never_uses_an_old_offer`](../../crates/atoll-auth/src/players/sessions.rs)
  checks that moving before consent invalidates the request.

## Mixed player checks for content

These tests read packets and server events. A phone is still needed to check
how the client draws them.

- **Open and use menus** — [`open_and_use_a_chest_without_moving_icons_or_replaying_a_page`
  and `open_and_use_a_list_and_dismiss_only_the_current_form`](../../crates/atoll-testkit/tests/all/bedrock/screens/menus.rs)
  compare Java slot clicks with Bedrock chest and form choices. They check
  refreshes, retired choices and closing. [`the_current_grant_controls_both_a_chest_and_a_form`](../../crates/atoll-server/src/menus/tests/permissions.rs)
  changes permissions while clicks are queued.

- **Place and use furniture** — [`furniture_keeps_its_turn_cells_audience_and_clicks`](../../crates/atoll-testkit/tests/all/bedrock/things.rs)
  checks both players using the same post. The Bedrock player then places a
  post from inventory, both clients see its solid cell and the Java player
  uses the new piece. The server checks its owner and the consumed item.

- **See creatures move and play animations** — [`creature_moves_plays_clips_and_takes_side_and_top_hits`](../../crates/atoll-testkit/tests/all/bedrock/things.rs)
  follows one guard's advance on Java and Bedrock. The phone bot checks
  the turn and the attack, hurt and death clips on that guard. A sentry
  without an attack clip gets a native swing.

- **See figures and read signs** — [`figures_turn_and_take_the_same_dialogue_choice`
  and `signs_bind_each_viewers_language_name_and_count`](../../crates/atoll-testkit/tests/all/bedrock/things.rs)
  compare a guide facing each viewer, the same dialogue choice on both
  clients and a clickable floating sign with each viewer's name, language
  and two successive counts.

- **Watch scenes with a moving camera** — [`camera_moves_and_returns_on_sneak_or_disconnect`](../../crates/atoll-testkit/tests/all/bedrock/screens/scenes.rs)
  checks that the Java camera and the Bedrock free camera move to the same
  world point. It checks the Bedrock timing, angles, title and fade, both
  players skipping and cleanup after a mid-scene disconnect.

- **Receive and apply a pack** — [`both_editions_receive_the_same_release_and_require_the_same_choice`,
  `the_game_port_alone_delivers_the_published_bytes` and
  `the_opening_world_registers_the_same_release_for_both_players`](../../crates/atoll-testkit/tests/all/proxy/bedrock/resources.rs)
  check the offer, refusal, ZIP bytes, completed stack and active tables.
  The bot uses game packets. The test fetches the web URL separately.
  [`chat_shifted_title_and_menu_use_their_own_published_pictures`](../../crates/atoll-testkit/tests/all/bedrock/screens/pictures.rs)
  checks use of that release's distinct glyphs and button image after login.

- **See player skins in both directions** — **partial**.
  [`java_skin_reaches_a_tracking_phone_and_a_later_arrival`](../../crates/atoll-testkit/tests/all/bedrock/things.rs)
  supplies a synthetic Java skin after spawn. One phone observes a
  [skin update](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/player-skin-packet/),
  the next sees the cached skin at spawn. The test also checks a classic
  Bedrock skin between phones. Only 64 × 32 and 64 × 64 classic images
  are accepted. Persona and premium skins keep the fallback.
  **Missing** — Java sees the Bedrock player's identity with a default
  appearance. A Bedrock image does not supply the [signed texture property](https://minecraft.wiki/w/Skin)
  for a [Java player profile](../../vendor/pumpkin/crates/pumpkin-protocol/src/java/client/play/player_info_update.rs).
  Atoll does not upload players' images to a signing service. The reverse
  check needs a Java client receiving a matching signed texture.

## Mixed play checks

These tests compare the packets and game results seen by two players.
They cannot confirm how a device draws a frame or plays audio.

- **Move items and use them with a click** —
  [`moved_items_keep_their_identity_and_both_clients_use_the_same_item`](../../crates/atoll-testkit/tests/all/proxy/bedrock/resources.rs)
  splits a stack, selects the moved token and checks the same use, interaction
  and hit events for both players. A stale hand cannot trigger a use.
  No bot has used an item that you hold down, such as food or a bow.
- **Place and break blocks** — **partial**.
  [`turning_and_mining_a_light_changes_one_cell_for_both_players`](../../crates/atoll-testkit/tests/all/proxy/bedrock/resources.rs)
  places a light in two orientations and mines it each time. Both players
  see the same cell change and return to air. A late arrival sees the
  first orientation in the chunk.
  **Missing** — an ordinary block such as stone. The light is a custom block,
  which Atoll places and breaks itself. An ordinary block goes through the
  engine's own code, and no Bedrock bot has placed or broken one yet.
- **Read the sidebar, bars and titles** —
  [`live_lines_keep_their_ids_and_each_players_language`](../../crates/atoll-testkit/tests/all/bedrock/screens.rs)
  checks the sidebar, action bar, boss bar, title and subtitle, including
  translated text and cleanup.
  [`a_round_updates_one_progress_bar_for_both_players`](../../crates/atoll-testkit/tests/all/bedrock/screens/game.rs)
  follows a match bar through a progress change and removal.
  [`chat_shifted_title_and_menu_use_their_own_published_pictures`](../../crates/atoll-testkit/tests/all/bedrock/screens/pictures.rs)
  checks each edition's title glyph against its published pack.
- **Hear sounds and music** —
  [`sound_at_a_block_and_music_that_follows_and_stops`](../../crates/atoll-testkit/tests/all/bedrock/screens/sounds.rs)
  checks a bell's position, volume and pitch, then music attached to each
  listener and its stop packet.
  [`the_published_music_category_stops_without_stopping_the_same_effect`](../../crates/atoll-testkit/tests/all/bedrock/screens/pictures.rs)
  checks the same published sound on two channels.
- **Play all four games and Ghost House in mixed rounds** —
  [`capture_bedrock_holds_the_hill_and_both_hear_the_win`,
  `ring_returns_both_players_between_bouts_and_scores_the_majority` and
  `parkour_records_both_finishers_after_the_checkpoint`](../../crates/atoll/tests/games/bedrock/courses.rs),
  [`skirmish_counts_a_bedrock_sword_hit_on_a_java_player`](../../crates/atoll/tests/games/bedrock.rs)
  and [`ghost_house_java_ghost` and `ghost_house_bedrock_ghost`](../../crates/atoll/tests/games/bedrock/house.rs)
  run the games in small arenas and check saved results. Both ghost draws
  include the lights coming on at three of four keys.
  [`bedrock_and_java_play_ghost_house_from_the_gate_to_the_result`](../../crates/atoll/tests/up/ghost_house.rs)
  also covers the public route into a generated manor.
- **Watch as a spectator** —
  [`both_editions_can_watch_a_runner_and_return_to_play`](../../crates/atoll-testkit/tests/all/bedrock/screens/game/spectator.rs)
  swaps the roles in one match. Each spectator sees the runner move and
  disappears from the runner's view. The Bedrock spectator can fly and read
  match announcements. A hit, item use, transfer and drop leave the round
  and kit unchanged. The same transfer works after returning to play.
  [`spectators_can_still_choose_a_menu_action_without_taking_the_icon`](../../crates/atoll-testkit/tests/all/bedrock/screens/menus.rs)
  checks that both spectators can use a game menu.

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
No player chat and no command packet of a client reaches the private game
stream. The proxy sends the approved display as player text and sends notices
separately. A local Xbox sender's verified ID accompanies the display. Java
senders and messages relayed from another proxy have no Xbox ID attached.

There is one exception for commands. The game server answers those of
[installed parts](hud-menu-runtime.md#lists-of-parts), so the proxy writes a
packet of its own with nothing but the name, and only for a name that is
switched on. The game server compares each command with that form byte for byte
and ends the visit for any other one.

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
