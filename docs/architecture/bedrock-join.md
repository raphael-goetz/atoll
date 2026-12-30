# Bedrock join review

This review follows a direct join to the bundled proxy. It compares
[Mojang's NetherNet guide](https://mojang.github.io/bedrock-protocol-docs/guides/nether-net-onboarding-guide/)
and [protocol 2259](https://mojang.github.io/bedrock-protocol-docs/1.26.71/)
with [the test player](../../crates/atoll-testkit/src/bedrock/session.rs)
and [the listener](../../crates/atoll-proxy/src/bedrock.rs). The schemas
describe packet fields. They do not specify every timeout or the point at
which a retail client dismisses a loading screen. A real device still needs
to confirm those behaviours.

## Versions

Mojang's [stable changelog](https://mojang.github.io/bedrock-protocol-docs/changelog/)
lists [26.71](https://feedback.minecraft.net/hc/en-us/articles/51139845580557-Minecraft-Bedrock-Edition-26-71-Hotfix-Changelog)
on 15 December 2026 with zero packet changes from 26.70. Both use 2259.
The server advertises 1.26.71. It checks the integer in both settings and
login. A different number gets an older or newer version explanation.

The [preview releases](https://github.com/Mojang/bedrock-protocol-docs/releases)
have higher protocol numbers. The **All** view in the changelog compares
successive builds. These changes rule out aliasing either preview to 2259.

* [1.27.0-preview.20](https://mojang.github.io/bedrock-protocol-docs/1.27.0-preview.20/)
  uses 2269. It adds ClientboundPackSettingsRemotePackCatalog (368) and
  ClientboundShiftCollections (369), removes MotionPredictionHints (157)
  and changes ClientboundAttributeLayerSync, ClientboundPlayAudioContent,
  ClientboundTextureShift and LegacyTelemetryEvent. Disc press changes
  also touch the container and item action types in InventoryContent,
  InventorySlot, InventoryTransaction, ItemStackRequest, ItemStackResponse
  and PlayerAuthInput.
* [1.27.0-preview.22](https://mojang.github.io/bedrock-protocol-docs/1.27.0-preview.22/)
  uses 2272. NetworkSettings gains a Zstd option, StartGame adds a global
  chat flag to managed chat, ResourcePacksInfo drops the preview premium
  flag and PlayerAction gains an action. Other schema changes affect AddActor,
  AddPlayer, ContainerRegistryCleanup, InventoryContent, InventorySlot,
  ItemStackRequest, ItemStackResponse, LegacyTelemetryEvent, PlayerAuthInput,
  ServerboundDiagnostics, SetLastHurtBy, SetPassengerOfBlock, SetPlayerGameType,
  SetPlayerInventoryOptions, SpawnParticleEffect, UpdateAbilities and
  UpdatePlayerGameType. A schema change can be an enum rule alone.

## From the address to the first world

| Exchange in order | Proxy behaviour and what a phone still has to verify |
| --- | --- |
| TCP, `GET /v1/join` | The response includes name, level, player count, maximum, game type, protocol and version. The bot checks all seven fields before posting. The direct protocol defines no server picture. A phone may stop on a bad status or list version before there is a join to log. List pings are anonymous and uncorrelated. |
| `POST /v1/join/{networkId}` | One full ICE offer and one answer. A non-success response ends the attempt without a client retry. The bot uses a numeric address, a direct HTTP client and a synthetic self-signed token. It never tests DNS, a phone's local network permission, real Xbox discovery, account policy or the size and shape of a retail offer. The listener bounds the request at 128 KiB and 10 seconds. |
| SDP identity and trust | Verify the offer token and detached signature over all fingerprints, strip the assertion, then sign the answer with the long-lived P-384 key. The bot checks signatures, expiry and an optional pin immediately. A human must review an unknown key. Clock skew, a changed identity or time spent reading the trust dialog can stop the join. |
| ICE, DTLS, SCTP | The listener uses ICE Lite and one UDP port. The client opens ordered reliable and unordered zero-retry channels. A complete message starts with zero. Only reliable fragments count down to zero. The bot uses the same WebRTC library over loopback. We expect exact channel labels, no subprotocol and in-band negotiation. A reassembled batch may use at most 2,560,000 bytes. A different implementation, a blocked UDP route, NAT, candidate selection, packet loss or an unanswered trust prompt can exhaust the 30-second limit. |
| [RequestNetworkSettings 193](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/request-network-settings-packet/) → [NetworkSettings 143](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/network-settings-packet/) | The first batch contains only the big-endian protocol number in its request. No RakNet prefix. After the reply use Deflate at 256 bytes, with a compression marker on every batch. The bot reads threshold and algorithm. It ignores the throttle fields and fast SCTP recovery setting. |
| [Login 1](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/login-packet/) | Login must come first in the batch after settings. The proxy verifies the issuer, audience, time, Xbox identity and signed client data, then matches the client key to the offer. The bot uses offline authentication type 2, a small synthetic profile and no large skin. Retail uses checked type 0. A real token, gamertag or skin can fail where the bot passes. |
| Handshake 3/4, [PlayStatus 2](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/play-status-packet/), Disconnect 5 | Like Pumpkin's NetherNet listener, the proxy relies on DTLS and goes directly to LoginSuccess without a second application encryption handshake. The bot does not require that exchange. It reads a disconnect reason directly. Retail may choose a stock error or stop at the list instead. |
| [ClientCacheStatus 129](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/client-cache-status-packet/) | The bot declines the blob cache in a separate batch. Mojang places cache status at login without requiring a batch boundary. The proxy also accepts a single cache flag immediately after Login in the same batch. No other packet can share it. The server sends self-contained chunks in either case. |
| [ResourcePacksInfo 6](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-packs-info-packet/) → [client response 8](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-client-response-packet/) → [ResourcePackStack 7](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-stack-packet/) → 8 | After admission the proxy offers a companion pack if the destination has one. Even the empty list needs DownloadingFinished and then ResourcePackStackFinished. The bot responds without a consent dialog and can simulate a cache hit. It never applies graphics resources. A refusal of a required pack stops the join. An optional failure needs another acknowledgement of an empty stack. |
| Optional ResourcePackDataInfo 82 → ResourcePackChunkRequest 84 → [ResourcePackChunkData 83](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-chunk-data-packet/) | The bot requests pieces over the game connection and verifies the size and hash. A phone may instead follow the advertised URL, rely on its own cache, retry pieces or need more time to install the pack. Check the URL from the player's network. |
| [JigsawStructureData 313](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/jigsaw-structure-data-packet/), [VoxelShapes 337](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/voxel-shapes-packet/) | The game sends these definitions before StartGame. The bot does not build structures or look up collision shapes from them. A device can fail here before requesting a radius. |
| [StartGame 11](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/start-game-packet/) | The destination first authenticates the private link and agrees on tables and entity number. The bot reads the start position and weather, skips many settings and saves custom block definitions when present. It does not require the complete settings tail, install block properties, resolve hashed IDs or validate optional server information and telemetry. |
| SyncActorProperty 165, BiomeDefinitionList 122 | The game declares Creaking properties and the biome definitions. The bot does not use either to render the world. The waiting room sends a smaller set of definitions. |
| ItemRegistry 162, optional AvailableActorIdentifiers 119 | Built-in and selected custom entries use the agreed tables. The bot records IDs, definitions and names. It cannot verify that a device resolves every component, texture or entity definition. |
| CreativeContent 145, CraftingData 52, InventoryContent 49 | The game supplies groups, recipes and contents. The bot can inspect slots and recipes without constructing the actual creative inventory or recipe screens. |
| SetActorData 39, UpdateAbilities 187, UpdateAttributes 29 | The engine supplies the player's metadata, abilities and starting attributes. A phone applies them to movement and the interface. The bot observes only a subset. |
| [RequestChunkRadius 69](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/request-chunk-radius-packet/) → [ChunkRadiusUpdated 70](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/chunk-radius-updated-packet/) | The bot requests four chunks immediately after the start packet. A phone may wait for more definitions or ask for a different radius. The server clamps the request. |
| [NetworkChunkPublisherUpdate 121](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/network-chunk-publisher-update-packet/), [LevelChunk 58](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/level-chunk-packet/), PlayStatus 2 | The game queues at least five chunks before PlayerSpawn. Waiting sends 25 all-air chunks. The bot observes terrain but does not wait for a rendered centre chunk, lighting, collision or a usable frame. |
| [SetLocalPlayerAsInitialized 113](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-local-player-as-initialized-packet/) | The bot immediately echoes the runtime ID on PlayerSpawn. The proxy waits for the matching ID, the game server's arrival proof and the seat authority. The bot's connect call can finish before the last two. By default the proxy allows ten seconds after channel setup, extended by the configured pack deadline for a nonempty offer. The bot allows thirty seconds for the entire join. |
| PlayerList 63, AddPlayer 12, MovePlayer 19, PlayerAuthInput 144 | Other players can appear during loading. The bot checks list membership and coordinates and answers teleports without waiting for a frame. It never renders skins or checks the animation against terrain. |
| NetworkStackLatency 115 | The bot automatically answers server probes. A phone that is applying a pack, rendering terrain or moving into the background can pause and miss one. |
| [AvailableCommands 76](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/available-commands-packet/), [CommandRequest 77](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/command-request-packet/) and Text 9 | After the seat is established the proxy supplies its own command palette. The bot reads roots, arguments and choices and sends commands directly. It does not test the keyboard, command picker, account privacy controls or client-side chat filtering. Managed Chat is not enabled in StartGame. |
| [ChangeDimension 61](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/change-dimension-packet/) → [PlayerAction 36](https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/player-action-packet/) | On later moves the bot acknowledges each dimension immediately with action 14. A phone might wait for a loading-screen signal or terrain. The proxy waits for that acknowledgment before releasing the next world's chunks. This ordering, especially the two changes between overworlds, needs a device test. |

## Reading a failed join

Each admitted POST produces one `Bedrock join` event when the seat is
confirmed or the attempt ends. `steps_ms` is the elapsed time since the
previous step. A final `failed` entry shows how long the unfinished step
took. `elapsed_ms` covers the entire attempt. The reason is a fixed
explanation. No user text, account, address, offer or token enters
the event. Traffic dropped at the pre-HTTP limit and server-list checks
cannot be identified as joins. Studio keeps the latest eight failures in
the running host. A restart clears the list.

If no POST arrives, check the address and TCP first. An answer followed by
silence points to the trust prompt or UDP. A stop after settings points to
the login and account check. After a pack confirmation, compare the last
world or chunk step with the loading screen on the device. An initialized
player still needs the two server-side confirmations.
