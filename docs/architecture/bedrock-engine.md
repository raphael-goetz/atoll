# Bedrock and Java in one game world

The mixed tests in [atoll-testkit](../../crates/atoll-testkit/tests/all/bedrock.rs)
start a disposable flat world. Only the test fixture enables direct Bedrock
connections. It requires offline mode, loopback and no forwarding. The two
players use separate sockets. The Bedrock player signs its own test identity,
opens both data channels, answers pack offers and waits for spawn. These tests
do not establish that a phone can sign in through the public proxy.

Run `cargo test -p atoll-testkit --test all bedrock` for the live scenarios and
`cargo test -p atoll-testkit --lib bedrock` for the test client. The
[world comparisons](../../crates/atoll-testkit/tests/all/bedrock/world.rs)
read each client's packets. Positions use feet and health uses half hearts.
For block comparisons, the fixture maps a Java block state to the two Bedrock
layer IDs expected by the pinned engine. That checks what was sent. It cannot
independently validate the engine's block mapping against a retail client.

The first mixed run passed the offline guard, version rejection, terrain,
player movement, containers, doors, clock and game mode changes, crafting,
moving stacks, dropping and picking up items, and walking inside a small
border. The border check reads the size notification on Java. Water and
ladders are compared as blocks. Swimming and climbing remain untested.

The chat, fall, melee and respawn scenarios failed in that run. It ended
before their assertion messages were available. The changes below address
differences found in the code. Their effect on those failures still needs
a mixed run. The weather test now runs by default and checks rain, thunder
and clearing skies.

The [figure scenes](../../crates/atoll-testkit/tests/all/bedrock/things.rs)
place two viewers on opposite sides of a guide. They check the skin, the
two head angles, clicks, dialogue choices, a late reply and withdrawal.
A second scene changes a bound number on a clickable sign in two languages.
These checks observe packets and host events. They cannot establish how a
phone draws the text, positions the nameplate or applies its skin settings.

## Differences

Paths start in `vendor/pumpkin/crates/pumpkin-core/src` unless noted.
Patch numbers refer to the [engine patch log](../../vendor/PATCHES.md).
“Changed” describes the implementation and does not imply a passing test.

| What happens | Where | Status |
| --- | --- | --- |
| Bedrock use on an actor absent from the world used to stop before the host's reach and visibility checks. Both editions now reach the same figure handler. | `net/bedrock/play/inventory_action.rs`, [figures](../../crates/atoll-pumpkin/src/figures.rs) | Changed in P278 |
| Java resolves a mannequin texture from the pack. Bedrock needs pixels in a temporary player profile. Older builds and visitors without the pack get a default look. | `entity/player.rs`, [figure packets](../../crates/atoll-pumpkin/src/figures/wire/bedrock.rs) | Changed in P279 and the release compiler |
| Bedrock signs use a stationary nameplate. It faces the viewer even for a fixed Java display. Line wrapping and text height can differ. | [Figure packets](../../crates/atoll-pumpkin/src/figures/wire/bedrock.rs) | Open visual difference |
| The standalone chat pipeline used to skip Bedrock recipients. Both editions now receive the same approved text. | [Atoll chat delivery](../../crates/atoll-pumpkin/src/chat.rs) | Changed, mixed test pending |
| A whole-block landing could round above the floor when converting eye height to feet. Restore a sixteenth-block surface only if it encodes to the same eye coordinate. | `net/bedrock/play/player_auth_input.rs` | Changed in P271 |
| Bedrock attacks had separate target and permission checks and always used full charge. Both editions now share target resolution, cooldowns and sweep eligibility. | `entity/combat.rs`, `entity/player.rs`, `net/bedrock/play/inventory_action.rs` | Changed in P268 and P269 |
| A respawn could omit unchanged vitals or bypass the guard against overlapping requests. Both editions now reset the last sent values and share the request path. | `world/mod.rs`, `entity/player.rs`, `net/bedrock/play/player_action.rs` | Changed in P266 and P267 |
| Only Java received weather transitions after joining. Bedrock now receives level changes and explicit stop events. | `world/weather.rs` | Changed in P265 |
| Block use could skip distance checks. Bedrock also had higher minimum reach for blocks and entities. Both editions now use the same range attributes. | `entity/player.rs`, `net/bedrock/play/inventory_action.rs` | Changed in P275 |
| A stationary player appeared lower before the first move. Spawn and movement now use the same vertical offset. | `entity/player.rs`, `world/entity_tracker.rs` | Changed in P276 |
| A late window close could dismiss a new chest. The server now checks the current window ID before closing or syncing the cursor. | `net/bedrock/play/container_close.rs`, `entity/player.rs` | Changed in P277 |
| Empty or incomplete staged archives could cause an invalid slice. A repeated pack completion could start another spawn. Direct login now checks byte ranges and accepts one completion. | `net/bedrock/login/resource_pack_response.rs` | Changed in P263 and P264 |
| A reply could reach a handler without a matching dialog. Each player now has up to 64 pending form IDs. A reply or cancellation consumes the ID. | `net/bedrock/play/modal_form_response.rs` | Changed in P273 |
| A cancelled connection could skip cleanup. Invalid play packets could leave the connection running. Direct play now also uses the forwarded limit of 4,096 queued inputs per player. | `net/bedrock/mod.rs`, `entity/player.rs` | Changed in P270, P272 and P274 |
| A client can name a different item from the selected stack. A listener can also change the hand before an interaction writes its result back. | `net/bedrock/play/inventory_action.rs` | Open here, tracked separately with item handling |
| Border initialization, size changes and warnings use Java packets. Border crossing has no mixed test. | `world/border.rs` | Open |
| A time update does not tell a Bedrock client whether the clock has stopped. | `world/time.rs` | Open |
| Bedrock chat has no Java player signature. The direct host sends approved text as a system message. | `net/bedrock/play/chat_message.rs`, Atoll chat delivery | Protocol difference |
