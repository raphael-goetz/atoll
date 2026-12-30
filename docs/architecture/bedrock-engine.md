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

The rain comparison is an ignored regression test. Run it explicitly with
`cargo test -p atoll-testkit --test all bedrock_and_java_receive_rain -- --ignored`.
The border test checks movement inside a resized border and the Java size
notification. It does not check the Bedrock border display or crossing.
Water and ladders are compared as blocks, without swimming or climbing.

## Differences

Paths below start in `vendor/pumpkin/crates/pumpkin-core/src`. A source
observation describes a code path. It does not imply a live test passed.

| What happens | Where | Status |
| --- | --- | --- |
| A repeated pack completion has no explicit guard in the response handler. | `net/bedrock/login/resource_pack_response.rs` | Open, source observation |
| A block click can use the item described in the request when it differs from the selected stack. The server must decide which item the player holds. | `net/bedrock/play/inventory_action.rs` | Open, source observation |
| An interaction listener can change the held item before the old result is written back. | `net/bedrock/play/inventory_action.rs` | Open, source observation |
| The form response handler forwards a reply without checking for a pending question in that handler. | `net/bedrock/play/modal_form_response.rs` | Open, source observation |
| Survival block reach has a five-block minimum for Bedrock. Java uses the interaction range attribute directly. | `entity/player.rs`, `block_interaction_range` | Open, source observation |
| The first player position and later movement use different vertical offsets. | `entity/player.rs`, `world/entity_tracker.rs` | Open, source observation |
| Rain and thunder changes go to Java clients. | `world/weather.rs` | Open, source observation |
| Border initialization, size changes and warnings use Java packets. Physical enforcement is a separate check. | `world/border.rs` | Open, source observation |
| A day time update does not tell a Bedrock client whether the clock has stopped. | `world/time.rs` | Open, source observation |
| Bedrock chat is delivered to Java as a system message without a player signature. | `net/bedrock/play/chat_message.rs` | Open, source observation |
