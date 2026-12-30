# Bedrock and Java in one game world

The mixed tests in [atoll-testkit](../../crates/atoll-testkit/tests/all/bedrock.rs)
start a disposable flat world or an isolated match. Only the test fixture
enables direct Bedrock connections. It requires offline mode, loopback and
no forwarding. The two players use separate sockets. The Bedrock player
signs its own test identity, opens both data channels, answers pack offers
and waits for spawn. These tests do not establish that a phone can sign in through the public proxy.

Run `cargo test -p atoll-testkit --test all bedrock` for the live scenarios and
`cargo test -p atoll-testkit --lib bedrock` for the test client. The
[world comparisons](../../crates/atoll-testkit/tests/all/bedrock/world.rs)
read each client's packets. Positions use feet and health uses half hearts.
For block comparisons, the fixture maps a Java block state to the two Bedrock
layer IDs expected by the pinned engine. That checks what was sent. It cannot
independently validate the engine's block mapping against a retail client.

The mixed suite passed the offline guard, version rejection, terrain,
player movement, containers, doors, clock and game mode changes, crafting,
moving stacks, dropping and picking up items, and walking inside a small
border, as well as chat, falls, melee, respawn and weather. The border check
reads the size notification on Java. Water and ladders are compared as
blocks. Swimming and climbing remain untested.

The [figure scenes](../../crates/atoll-testkit/tests/all/bedrock/things.rs)
place two viewers on opposite sides of a guide. They check the skin, the
two head angles, clicks, dialogue choices, a late reply and withdrawal.
A second scene changes a bound number on a clickable sign in two languages.
These checks observe packets and host events. They cannot establish how a
phone draws the text, positions the nameplate or applies its skin settings.

## Models and match props

The [actor runtime](../../crates/atoll-pumpkin/src/actors.rs) checks the
audience, world, chunk, range and pack before either edition gets a model.
Java gets the rig's item displays. Bedrock gets one registered actor from
the [pack index](bedrock-pack.md). An unavailable model stays hidden.
Furniture keeps its solid cells in the terrain. A click on a model identifies
the actor, then the server checks the player's ray against the same posed
boxes for both editions. The enclosing Bedrock target can include empty space.
A swing there does no damage.

The pack selects idle and walking clips by ground speed. For an attack,
wound or death, the host looks for a clip named `attack`, `hurt` or `death`
and sends the mapped animation name in an
[animation packet](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/animate-entity-packet/).
Without that clip it sends the corresponding actor event. How the client
draws that event depends on the model. The label shows the creature key's
path with spaces and its remaining and maximum health, rounded up.

The [mixed match scene](../../crates/atoll-testkit/tests/all/bedrock/things/house.rs)
uses the game host directly. It checks kits, invisibility, hiding a player
and their gear, moving head props, a private item and five block states.
The model and match tests install small test indexes after direct login.
The [storm and picture tests](../../crates/atoll-testkit/tests/all/bedrock/screens/game.rs)
check the two sockets for lightning, rain, thunder, dust, a title picture
and a heartbeat that stops.

[Ghost House](../../crates/atoll-game-sdk/examples/ghost-house/) uses
vanilla vaults. They change from inactive to unlocking to ejecting. At
the configured quota (75% by default, rounded up), the game starts a
three-second wave of lamp changes. Maps can choose the lit block state.

Run `cargo test -p atoll --test games bedrock::` for the
[mixed rounds](../../crates/atoll/tests/games/bedrock.rs). These run
the guest components on small courses. The clients hold the hill in
Capture, leave the Ring, cross a Parkour checkpoint and land a sword hit
in Skirmish. Skirmish needs the `events` grant for live hits. The
[two Ghost House draws](../../crates/atoll/tests/games/bedrock/house.rs)
give each edition a turn as the ghost. The tests read the drawn vaults,
turn three of four keys, check the lamp and inspect the saved result.

The [public gate test](../../crates/atoll/tests/up/ghost_house/mixed.rs)
uses the published pack, the caretaker, the queue and a generated manor.
It follows whichever side each visitor draws. The route assumes a new
arena's first generation and first match. Run it with
`cargo test -p atoll --test up bedrock_and_java_play_ghost_house_from_the_gate_to_the_result`.
These tests inspect packets and results. They cannot verify how a retail
client renders a model, lights a texture or plays a sound.

## Differences

Paths start in `vendor/pumpkin/crates/pumpkin-core/src` unless noted.
Patch numbers refer to the [engine patch log](../../vendor/PATCHES.md).
“Changed” describes the implementation and does not imply a passing test.

| What happens | Where | Status |
| --- | --- | --- |
| Bedrock use on an actor absent from the world used to stop before the host's reach and visibility checks. Both editions now reach the same figure handler. | `net/bedrock/play/inventory_action.rs`, [figures](../../crates/atoll-pumpkin/src/figures.rs) | Changed in P278 |
| Java resolves a mannequin texture from the pack. Bedrock needs pixels in a temporary player profile. Older builds and visitors without the pack get a default look. | `entity/player.rs`, [figure packets](../../crates/atoll-pumpkin/src/figures/wire/bedrock.rs) | Changed in P279 and the release compiler |
| Bedrock signs use a stationary nameplate. It faces the viewer even for a fixed Java display. Line wrapping and text height can differ. | [Figure packets](../../crates/atoll-pumpkin/src/figures/wire/bedrock.rs) | Open visual difference |
| Match props were sent only to Java. Bedrock now receives worn models on invisible stands and fixed items as non-pickup item actors. | [Game props](../../crates/atoll-pumpkin/src/arena/presentation/props.rs), `net/bedrock/play/mod.rs` | Changed in P281 and the host |
| Equipment changes could be lost after a player or creature appeared. The tracker checks that the correct spawn reached the viewer's queue. | `world/entity_tracker.rs` | Changed in P282 |
| A private reveal marks the player for the selected viewer. A packed head model gets bright edges. Other viewers keep the ordinary model. Bedrock can obscure these edges behind a wall. | `world/entity_tracker.rs`, [wearable models](../../crates/atoll-pack/src/compiler/bedrock/items.rs) | Changed in P283 and the pack compiler. Wall visibility remains open |
| The shroud switches between ordinary and bright textures. Its eyes stay bright. Fixed items can still bob or turn. | [Actor packets](../../crates/atoll-pumpkin/src/actors/bedrock.rs) | Changed for worn props. Fixed item motion remains open |
| A match can replace the sky immediately, draw a dust trail and flash a temporary lightning bolt without striking a block. Bedrock gets one event per dust sample. | `world/weather.rs`, [match presentation](../../crates/atoll-pumpkin/src/arena/presentation.rs) | Changed in P284 and the host |
| The two editions use different vanilla event names. Play and stop resolve the pack first, then use the Bedrock names for the manor cues. | [Sound delivery](../../crates/atoll-pumpkin/src/sounds.rs), [Bedrock event names](https://github.com/Mojang/bedrock-samples/blob/main/resource_pack/sounds/sound_definitions.json) | Changed for these cues |
| The standalone chat pipeline used to skip Bedrock recipients. Both editions now receive the same approved text. | [Atoll chat delivery](../../crates/atoll-pumpkin/src/chat.rs) | Changed |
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
| Forwarded clients and direct tests with host definitions now use the server's hand for item interactions. The plain direct path still differs. | `net/bedrock/play/inventory_action.rs` | Changed in P304 and P280 |
| Border initialization, size changes and warnings use Java packets. Border crossing has no mixed test. | `world/border.rs` | Open |
| A time update does not tell a Bedrock client whether the clock has stopped. | `world/time.rs` | Open |
| Bedrock chat has no Java player signature. The direct host sends approved text as a system message. | `net/bedrock/play/chat_message.rs`, Atoll chat delivery | Protocol difference |
