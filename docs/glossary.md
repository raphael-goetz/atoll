# Atoll glossary

These definitions describe the [planned product](vision.md). The source column links to the relevant specification. The [roadmap](ROADMAP.md) tracks delivery.

[3](#3) · [A](#a) · [B](#b) · [C](#c) · [D](#d) · [E](#e) · [F](#f) · [G](#g) · [H](#h) · [I](#i) · [J](#j) · [K](#k) · [L](#l) · [M](#m) · [N](#n) · [O](#o) · [P](#p) · [Q](#q) · [R](#r) · [S](#s) · [T](#t) · [U](#u) · [V](#v) · [W](#w) · [Sources](#sources)

## 3

| Term | Meaning | Source |
|---|---|---|
| **3D map browser** | The Studio viewer that streams a selected map revision for exploration, annotation and comparison without joining Minecraft. | [Maps] |

## A

| Term | Meaning | Source |
|---|---|---|
| **Acceptance test** | A repeatable demonstration that checks a roadmap step’s stated completion criteria against observable results. | [Roadmap] |
| **Account linking** | Verifying that a person controls two accounts before connecting their identities for permitted features. | [Moderation] |
| **Acknowledgement** | A consumer’s report that a particular release was staged, applied or rejected, with the reason for any rejection. | [CMS] |
| **Action** | A typed request to change state, affect a world or call a service. Its outcome can feed another step. | [Parts] |
| **Action bar** | A short, replaceable line of text above the player’s hotbar. | [Content] |
| **Activation** | The point at which a consumer begins using a verified release. | [CMS] |
| **Activation boundary** | The safe moment to switch a set of related definitions, such as the next tick, pack confirmation, next match or restart. | [CMS] |
| **Actor** | The server-side object that owns gameplay state, movement and interactions for a model. In an audit record, the actor is the identity that performed an operation. | [Content], [Platform] |
| **Adapter** | The boundary that translates Atoll’s operations and events to the underlying engine or protocol and back. | [Runtime] |
| **Admission** | The authoritative decision to let a player or party enter a destination after checking policy and capacity. Confirmed arrival converts the reservation into occupancy. | [Network] |
| **Admission queue** | The network-wide line for players who cannot enter yet because admission is limited. | [Network] |
| **ADR (architecture decision record)** | A document that records a design choice, its status, rationale, consequences and verification steps. | [Roadmap] |
| **Affinity** | A placement rule that puts related workloads together. Anti-affinity spreads them apart, for example across machines that can fail independently. | [Cloud] |
| **Agent** | An AI agent works on a requester’s behalf. A node agent supervises processes on a machine. | [AI], [Cloud] |
| **Agones** | A system for running fleets of game servers on Kubernetes. Atoll has no Agones driver. | [Cloud] |
| **AI agent** | A software client that inspects state, proposes changes and invokes allowed operations on a user’s behalf. | [AI] |
| **All-in-one mode** | The local installation started by `atoll up` that runs the network services together and supervises game servers on one machine. | [Cloud] |
| **Allocatable capacity** | The resources a node can offer after setting aside room for its operating system and safety margin. | [Cloud] |
| **Allocation** | A claim on a unit of capacity, such as a match slot, a seat or a whole instance. | [Cloud] |
| **Allocation manifest** | The recorded assignments of logical content IDs to available visual representations for one target profile. | [Content] |
| **Allocation pool** | The finite set of available carrier states, glyphs or model selectors from which the pack compiler can assign unused values. | [Content] |
| **Animation clip** | A named sequence of keyframes and events that can play on a rig, such as a walk or wave. | [Content] |
| **Animation sampler** | The shared code that calculates a rig’s pose at a chosen point in a clip for the server and Studio preview. | [Content] |
| **Animation state machine** | Rules that select clips and transitions as an actor changes state, for example from idle to walking. | [Content] |
| **Annotation** | A review comment attached to a location and revision, kept separate from playable map data. | [Maps] |
| **Anvil** | A Minecraft world storage format that groups chunk data into region files. | [Maps] |
| **API (application programming interface)** | The typed requests, responses and events through which programs read or change Atoll. | [AI] |
| **Appeal** | An authenticated request to reconsider a sanction. A reviewer independent of the issuer decides whether to uphold, reduce or revoke it. | [Moderation] |
| **Apply** | Execute a plan after rechecking permissions, approval, expiry, evidence and expected revisions. The receipt distinguishes a committed request from work still running. | [AI] |
| **Approval** | A reviewer’s decision for a specific change, target and digest. Changing what was reviewed invalidates the approval. | [AI], [CMS] |
| **Arena** | An isolated play space allocated to a match. Several arenas can run at once inside one server process. | [Games] |
| **Arena distro** | A server profile that runs multiple independent minigame matches in one process using disposable world changes. | [Runtime] |
| **Arena slot** | One unit of capacity for hosting a match in a shared arena process. | [Games] |
| **Artifact** | A built or imported file identified by its contents, such as a pack archive, model or game component. | [CMS] |
| **Asset** | An input file used to create content, such as a texture, model or sound recording. | [Content] |
| **Assignment** | The recorded responsibility for the next action on a case or support ticket. | [Moderation] |
| **Atlas** | A texture that contains several smaller images, with coordinates indicating which part each model uses. | [Content] |
| **Atoll** | The Rust platform for building, running and supporting a Minecraft Java Edition network. | [Vision] |
| **Audit log** | A protected history of who requested, approved or performed an action, on whose behalf, against which target and with what outcome. | [Platform] |
| **Authentication** | Verifying the identity of a player, staff member, service or delegated client. | [Platform] |
| **Authorization** | Checking whether the authenticated identity can perform a specific action on a particular resource within the requested scope. | [Platform] |
| **Autoscaling** | Adjusting the desired number of replicas as demand changes, within the group’s minimum, maximum and budget. | [Cloud] |

## B

| Term | Meaning | Source |
|---|---|---|
| **Backend** | A game server behind a proxy that runs the world and processes gameplay. | [Network] |
| **Backend switch** | Moving a player between game servers while the proxy keeps the player’s original connection open. | [Network] |
| **Backpressure** | Pausing or slowing incoming work before it exceeds the receiver’s buffer or processing capacity. | [Network] |
| **Backup** | A separate, recoverable copy of persistent data and the manifests and artifacts needed to use it. | [Cloud] |
| **Baking** | Turning editable geometry, textures and transforms into client-ready models and atlases at build time. | [Content] |
| **Ban** | A timed or permanent restriction denying access within its scope, including new logins, transfers and affected live sessions. | [Moderation] |
| **Bedrock Edition** | The Minecraft client family for phones, tablets, Windows and consoles. Atoll accepts it next to Java Edition, except from consoles. | [Vision] |
| **Benchmark scenario** | A repeatable workload with specified software, hardware, maps, player behavior, timing and measurements. | [Runtime] |
| **Bin-packing** | A scheduling strategy that fits workloads onto as few suitable nodes as possible while respecting limits and placement rules. | [Cloud] |
| **Binding** | A typed connection from an authored field or interaction to a permitted data source, operation or game event. | [CMS] |
| **Biome** | A named environment associated with world locations that can affect terrain colors and other presentation. | [Maps] |
| **BLAKE3** | The digest algorithm used to identify immutable bytes in Atoll’s local object store. | [Platform] |
| **Blending** | Combining two or more animation poses, often to smooth a transition between clips. | [Content] |
| **Blob** | A stored sequence of bytes, typically a large file such as a texture, map chunk or compiled pack. | [Platform] |
| **Block** | A world cell with a material and properties. A custom block also has a logical definition that determines its behavior and appearance. | [Content] |
| **Block entity** | Extra stored data attached to a block position, such as a container’s contents or a sign’s text. | [Maps] |
| **Block list** | A player’s own restrictions on social contact, invitations and visibility. | [Network] |
| **Block state** | A particular combination of a block’s type and properties, such as orientation and whether a door is open. | [Content] |
| **Block substitution** | Encoding a custom block as a chosen vanilla state for the client while preserving its logical state on the server. | [Content] |
| **Blockbench** | A model and animation editor whose `.bbmodel` projects Atoll imports into a shared model representation. | [Content] |
| **Bone** | One node in a rig that moves a set of model parts relative to its parent. A bone can also carry other bones without visible geometry. | [Content] |
| **Boss bar** | A labeled progress bar displayed near the top of a player’s screen. | [Content] |
| **Bot** | A scripted, headless Minecraft client that can log in, play and check outcomes without a graphical interface. | [Runtime] |
| **Branch** | A named line of map revisions with a movable head and at most one writable workspace at a time. | [Maps] |
| **Brush** | A reusable editing tool that applies a shape, mask and material pattern at a chosen point. | [Maps] |
| **Build distro** | A creative server profile for editing and saving worlds with builder permissions and adjustable simulation rules. | [Runtime] |
| **Build session** | The editable state and simulation rules active while builders work in a project world. | [Maps] |
| **BYOK (bring your own key)** | An optional setup in which the operator supplies access to a model provider and bears that provider’s charges. | [AI] |

## C

| Term | Meaning | Source |
|---|---|---|
| **Camera bookmark** | A saved viewing position and orientation tied to a specific map revision. | [Maps] |
| **Camera path** | The sequence of positions, orientations and times that controls a viewer’s perspective during a scene. | [Content] |
| **Canary** | A small initial deployment that must pass health checks before a rollout continues. | [Cloud] |
| **Canonical digest** | A fingerprint of a value encoded according to fixed rules, so irrelevant differences such as object field order produce the same fingerprint. | [CMS] |
| **Capability** | A specific permission granted to an identity or game component for an action in a scope. A runtime capability describes feature availability instead. | [Platform], [Games] |
| **Capacity** | The amount of work a destination or node can accept in a stated unit, such as connections, arena slots or CPU units. | [Cloud] |
| **Capacity counter** | A count of available, reserved or occupied units of a particular kind. Players, concurrent matches and exclusive rounds can each have different limits. | [Cloud] |
| **Carrier** | A vanilla representation assigned to custom content so the client can display it, such as a reserved block state. The logical ID survives a change of carrier. | [Content] |
| **Carrier allocation** | Assigning each custom appearance an available vanilla representation and preserving earlier assignments when rebuilding a pack. | [Content] |
| **Case** | An investigation record that brings together reports, evidence, ownership, decisions, sanctions and appeals in a timeline. | [Moderation] |
| **Challenge** | An invitation to a specific opponent or party to enter a proposed match. | [Network] |
| **Channel** | A communication stream with a defined audience and rules for sending, receiving and retaining messages. | [Moderation] |
| **Chat pipeline** | The sequence that validates a message, checks permissions and sanctions, filters it, selects an audience and records delivery. | [Moderation] |
| **Checkpoint** | A verified save of a consistent world revision, including terrain, entities, points of interest and metadata. | [Maps] |
| **Chunk** | A vertical column of world data that the server loads, stores and sends as a unit. | [Maps] |
| **Chunk section** | A vertical subdivision of a chunk containing block states, biome information and related data. | [Maps] |
| **Chunk ticket** | A temporary reason to keep a chunk loaded while a player, edit or other task needs it. | [Maps] |
| **CI (continuous integration)** | Automated checks that build, lint and test changes before they are accepted. | [Platform] |
| **Cinematic** | A scene that directs a player’s camera and restores their view and other temporary state on completion or cancellation. | [Content] |
| **Claim** | A conditional request to take responsibility for an open case or ticket. Concurrent claims can have only one winner. | [Moderation] |
| **Clan** | A social group whose leaders manage invitations, membership and group mutes within the network’s rules. | [Network] |
| **CLI (command-line interface)** | The `atoll` commands for humans and scripts, generated from the same operation definitions as the API. | [AI] |
| **Cloud** | Atoll’s network management functions, from supervising local processes to scheduling work across many nodes. | [Cloud] |
| **CMS (content management system)** | The tools and storage for authoring, reviewing, publishing and distributing versioned content and configuration. | [CMS] |
| **Collision** | The physical boundary that controls movement through or around an object. It can differ from the visible model and interaction hitbox. | [Content] |
| **Compatibility record** | The exact engine revision, Java protocol, world data version, pack format and content schema a release supports. | [Runtime] |
| **Component (game)** | Rust game logic compiled into a WebAssembly component with a defined interface to the game host. | [Games] |
| **Component (item)** | A typed property attached to an item stack, such as its model, name or custom data. | [Content] |
| **Concept** | A reusable building block of a recipe. The nine concepts are definition, subject, place, state, event, condition, action, right and view. | [Parts] |
| **Condition** | A read-only question about permitted definitions, events or state, such as whether a player won on the specified map. | [Parts] |
| **Confinement** | A restriction that limits a player’s destinations or actions while preserving access to help. | [Moderation] |
| **Connection capacity** | The total number of connections a destination can accept, including spectators and other nonparticipants. | [Network] |
| **Consumer** | A server, proxy or other authorized client that receives and applies published content. | [CMS] |
| **Content addressing** | Identifying stored data by its digest so identical objects can share storage and consumers can verify their contents. | [Platform] |
| **Content definition** | A validated description of what an authored object looks like, how it behaves and which other objects it needs. | [Content] |
| **Content entry** | One independently versioned object in Kraken, such as a message bundle, menu or game definition. | [CMS] |
| **Content ID** | Kraken’s permanent logical ID for an entry. Editors can rename its human-readable key without breaking references. | [CMS] |
| **Content release** | Every entry of one environment at one moment, created by a publication in Kraken and never changed. Named by a `rel_…` ID. | [CMS] |
| **Control plane** | The part of Atoll that stores the intended network configuration and coordinates placement, scaling and deployments. | [Cloud] |
| **Controller** | The control-plane process that compares the desired network with observations and orders work to close the gap. | [Cloud] |
| **Conversation** | The ordered exchange of messages between a player and support staff, retained across server changes. | [Moderation] |
| **Cookie** | A small value a Minecraft client can return on a later connection. Atoll uses it to reference a handoff that the receiving proxy verifies. | [Network] |
| **Cooldown** | The period before an action can be used again, measured in simulation ticks or durable time according to scope. | [Games] |
| **Copy-on-write (COW)** | A world storage policy that reads unchanged data from a shared snapshot and records modifications in a private overlay. | [Runtime] |
| **Correlation ID** | An identifier shared by related requests, events and logs so an operator can trace a single action across services. | [Platform] |
| **Cosmetic** | An appearance or effect a player can equip, subject to ownership and visibility rules. | [Games] |
| **Countdown** | The waiting-room timer that can start, shorten, stop or lock admission as eligible player counts change. | [Network] |
| **CPU unit** | One logical processor’s worth of scheduling capacity. One full unit of average use consumes one CPU-second per elapsed second. | [Cloud] |
| **Crate** | A Rust library or executable unit in the Atoll workspace, with its own responsibility and dependencies. | [Platform] |
| **Cube** | A box-shaped piece of model geometry whose faces can use different areas of a texture. | [Content] |
| **Culling** | Omitting geometry that cannot be seen, such as faces hidden against opaque neighboring blocks. | [Maps] |
| **Cursor** | A saved position in ordered results or an event stream, used to continue a query or resume delivery. | [CMS] |
| **Custom block** | A block identified by Atoll’s logical state, represented to players by a carrier or display and governed by server-side placement, break and drop rules. | [Content] |
| **Custom item** | A logical item with a server-validated identity, attributes, model and actions carried by an ordinary Minecraft item stack. | [Content] |
| **Custom mob** | A creature whose definition combines a rig, animation behavior, attributes, movement, AI goals and drops. | [Content] |

## D

| Term | Meaning | Source |
|---|---|---|
| **Definition** | A typed, versioned value, file or reference that other definitions, rules and views can use. | [Parts] |
| **Delegation** | Giving a client limited authority to act on a requester’s behalf, bounded by the requester’s own rights and current policy. | [AI] |
| **Delivery outcome** | The recorded fate of a message, distinguishing attempts, rejection, transformation and actual delivery to an audience. | [Moderation] |
| **Delta** | The changes needed to advance a known snapshot to a later generation. | [CMS] |
| **Dependency** | An entry, asset or component that another object needs. A release resolves each dependency to a specific version. | [CMS] |
| **Dependency pin** | A fixed reference to the exact revision or digest of a required input, so later edits cannot change the approved build. | [CMS] |
| **Deployment** | An attempt to put a selected release into service on a set of instances and verify the outcome. | [Cloud] |
| **Design token** | A named design value, such as a color or spacing measurement, shared by Studio components. | [Platform] |
| **Desired state** | The configuration the operator has requested, including which template to run and how many replicas to keep. | [Cloud] |
| **Deterministic build** | A build that produces identical bytes from identical source, compiler, allocation and target inputs. | [Content] |
| **Development distro** | A server profile for testing changes with hot reload, debugging and profiling tools. | [Runtime] |
| **Diagnostic** | An explanation of a failed or questionable check that identifies the affected input and how to investigate or correct it. | [AI] |
| **Diff** | A comparison of two versions that identifies additions, removals and changes. | [CMS] |
| **Digest** | A compact fingerprint calculated from data to identify exact content and detect changes. | [Platform] |
| **Dimension** | A distinct space within a world, with its own terrain, coordinates and rules. | [Maps] |
| **Dioxus** | The Rust user interface framework used to build Studio’s components and browser application. | [Platform] |
| **Directory** | The live list of replicas, endpoints, capabilities, releases, availability and occupancy that routing consults. | [Network] |
| **Display entity** | A client-visible item, block or text representation whose position and appearance the server controls independently of gameplay. | [Content] |
| **Distribution** | Delivery of a release to its consumers, which may activate it at different times. A server distribution is called a distro. | [CMS], [Runtime] |
| **Distro** | A server distribution that pairs a purpose-built set of compiled features with a runtime profile that selects which to enable. | [Runtime], [Crates] |
| **Draft** | An editable set of proposed changes based on a specific release. Players continue to see the published content while editing and review proceed. | [CMS] |
| **Drain** | Stop taking new allocations, then move players or let matches finish before stopping the instance. | [Cloud] |
| **Drop** | An item or other reward produced when a block breaks, a mob dies or another game action succeeds. | [Content] |
| **Dry run** | A check of validity, cost, risk and expected effects that leaves the target unchanged. | [AI] |
| **DTO (data transfer object)** | A shared typed representation of information exchanged between clients and services. | [Platform] |

## E

| Term | Meaning | Source |
|---|---|---|
| **Easing** | A curve that changes the rate of motion during an animation interval. | [Content] |
| **Edge** | The player-facing proxy that owns the client connection. | [Network] |
| **Edit plan** | A previewable change tied to a base revision, selection, mask, seed, physics policy and maximum size. | [Maps] |
| **Effect** | A typed request from a game component to change the world or player state, which the host checks before execution. | [Games] |
| **Effective policy** | The combined restrictions that currently apply to a player in a given scope, including overlapping sanctions. | [Moderation] |
| **Elimination** | A game event that ends a participant’s active role for the current life, round or match. | [Games] |
| **Embedded storage** | A database and object store that run locally as part of Atoll, without a separate database service. | [Platform] |
| **Emitter** | A point or area that triggers sound playback for eligible listeners according to distance, region or timing. | [Content] |
| **Engine hook** | A defined point in the server lifecycle where Atoll can observe an event, check policy or change how the engine handles it. | [Runtime] |
| **Entitlement** | A recorded right to use an item, feature or cosmetic, usually granted by a purchase or reward. | [Games] |
| **Entity** | A game object with its own identity and position in a world, such as a player, mob or display. | [Runtime] |
| **Environment** | An isolated target such as development, staging or production, with its own permissions, active release and publication history. | [CMS] |
| **Environment head** | The pointer to the release currently selected for an environment. Each consumer reports which release it has actually activated. | [CMS] |
| **Erasure** | A tracked process that removes eligible source and derived player data and records retention exceptions and backup expiry. | [Moderation] |
| **Escalation** | Moving a support request to staff with the authority or expertise to handle it. | [Moderation] |
| **Event** | A typed fact from an identified source, such as a confirmed round result. A recipe can subscribe to it. | [Parts], [Platform] |
| **Evidence** | Preserved material for a case with its source, capture time, integrity digest, visibility and retention rules. | [Moderation] |
| **Evidence buffer** | A short, bounded history of recent events from which authorized context can be preserved when a report arrives. | [Moderation] |
| **Execution budget** | The time, memory, instruction allowance and host calls a single match may consume. | [Games] |
| **Expiry** | The time at which a temporary restriction, permission or claim stops applying automatically. | [Moderation] |
| **Export** | A verified, time-limited copy of a requester’s eligible records with other people’s information redacted. | [Moderation] |

## F

| Term | Meaning | Source |
|---|---|---|
| **Fact** | A named value or comparison the host reads from one record for an authorized caller. A wardrobe can check whether someone finished a quest without seeing their progress. | [Parts] |
| **Failure domain** | A set of resources that can fail together, such as all the processes on one machine. | [Cloud] |
| **Fallback** | The next permitted destination when a move fails or a backend becomes unavailable, usually a lobby or limbo. | [Network] |
| **Feature flag** | A versioned setting that enables or disables behavior for a defined target. | [CMS] |
| **Fencing** | Rejecting writes or commands from a former owner after a newer owner takes over. | [Cloud] |
| **Filter** | A versioned rule that evaluates chat for restricted content or patterns before delivery. | [Moderation] |
| **Fixture** | A fixed input or data set used to check behavior consistently across builds. | [Runtime] |
| **Fleet** | A collection of server replicas managed together. Atoll calls this a group. | [Cloud] |
| **Font** | A collection of glyphs and spacing rules used to render text, icons and interface elements. | [Content] |
| **Forwarding** | Passing a player’s authenticated identity from a trusted proxy to a backend during login. | [Network] |
| **Friend** | A player with an accepted social connection, subject to both players’ visibility and contact settings. | [Network] |
| **Fuel** | A metered allowance of WebAssembly execution work that bounds the guest even if its logic fails to yield. | [Games] |
| **Furniture** | A placeable object with an anchor, orientation and one or more visual parts, possibly with separate collision, seats and interactions. | [Content] |

## G

| Term | Meaning | Source |
|---|---|---|
| **Game** | An authored experience defined by rules, content and a component that can run as many separate matches. | [Games] |
| **Game definition** | The editable rules, phases, team sizes, presentation and content references of a game. | [Games] |
| **Game host** | The runtime that starts game components, supplies checked inputs and enforces match boundaries and budgets. | [Games] |
| **Game release** | A game definition and executable component pinned together with the exact maps, kits, packs and other dependencies they require. | [Games] |
| **Game SDK (software development kit)** | The permissive Rust types, bindings, macros and gameplay functions authors use to build game and service components. | [Games], [Parts] |
| **Game template** | A starting project with Rust logic, definitions, assets and tests from which the scaffolder creates a new game. | [Games] |
| **GDPR** | The General Data Protection Regulation. Atoll’s privacy work includes registered procedures for finding, exporting, retaining and erasing player data. | [Roadmap], [Moderation] |
| **Generation** | A number that advances on each publication within an environment, including rollback. Replicas use a separate generation to distinguish process lifetimes. | [CMS], [Cloud] |
| **Glyph** | A drawable symbol in a font, such as a letter, icon or part of a menu background. | [Content] |
| **Glyph advance** | The signed horizontal distance the text cursor moves after drawing a glyph. Negative spacing moves it back so elements can overlap. | [Content] |
| **Group** | A named set of servers managed under one template revision, placement policy, scaling policy and rollout policy. A group can exist with zero running replicas. | [Cloud] |
| **Guest** | The game component running inside the host’s sandbox, with access only to granted interfaces. | [Games] |

## H

| Term | Meaning | Source |
|---|---|---|
| **Handoff** | A short-lived, single-use record that lets a new proxy recover verified session and reservation state during a transfer. | [Network] |
| **Handshake** | The opening protocol exchange in which the client declares its version, destination and intent, such as status, login or transfer. | [Network] |
| **Headroom** | Capacity deliberately left unused for startup peaks, demand bursts or recovery. | [Cloud] |
| **Health** | Evidence that a process is alive and operating within its limits. A healthy server can still be preparing a world or draining. | [Cloud] |
| **Heartbeat** | A periodic report of liveness and current state from a node or server. | [Cloud] |
| **Hitbox** | The volume the server checks to decide whether an attack or interaction reached an intended target. | [Content] |
| **Hologram** | Text or imagery displayed at a location in the world, often with different content for different viewers. | [Content] |
| **Hot reload** | Activating compatible content or logic without restarting the server, at a boundary safe for the affected players. | [Runtime] |
| **HUD (heads-up display)** | Information visible during play, such as scores, timers, icons and progress bars. | [Content] |

## I

| Term | Meaning | Source |
|---|---|---|
| **Idempotency key** | A caller-supplied identifier that lets an identical retry recover the original result. Reusing the key with different inputs causes a conflict. | [AI] |
| **Identity** | The account or service record to which Atoll ties authentication, permissions and accountability. | [Platform] |
| **Inference** | Running a model to generate or classify content, either locally or through an optional provider. | [AI] |
| **Instance** | One concrete server managed on a node, with its own identity, lifecycle, resources and assigned template revision. | [Cloud] |
| **Interaction entity** | A target that captures a click or attack and forwards it to its owning actor for validation. | [Content] |
| **Internationalization (i18n)** | Designing content and interfaces so messages and formatting can vary by locale. | [CMS] |
| **Interpolation** | Computing intermediate values between keyframes or display updates, such as the rotation halfway through a turn. | [Content] |
| **Inverse kinematics** | Solving for joint rotations that put a chosen part of a rig, such as a foot, at a target position. | [Content] |
| **Invitation** | A time-limited offer to join a party, game or private round, subject to eligibility when accepted. | [Network] |
| **Item stack** | A quantity of one item and its component data held in an inventory slot or present in the world. | [Content] |

## J

| Term | Meaning | Source |
|---|---|---|
| **Java Edition** | The Minecraft client and protocol family Atoll targets. The server implementation is Rust. | [Runtime] |
| **Job** | A tracked unit of background work with an identity, progress, resource budget and final result or failure. | [AI] |
| **Journal** | A durable record of edit progress and before-and-after values used for undo or recovery after interruption. | [Maps] |
| **JSON Schema** | A machine-readable description of a JSON document’s structure and value constraints, shared by validators and editors. | [Platform] |
| **JVM (Java Virtual Machine)** | The runtime that executes Java server software. Its process footprint includes the Java heap and memory used outside it. | [Vision] |

## K

| Term | Meaning | Source |
|---|---|---|
| **Keyframe** | A value authored at a specific time on an animation channel, such as a bone’s rotation. | [Content] |
| **Kick** | A one-time instruction to disconnect a particular session. It does not bar a later login. | [Moderation] |
| **Kit** | A named set of equipment, quantities, default slots and restrictions available to a player. | [Games] |
| **Kraken** | Atoll’s CMS for authored content and configuration. Player progress, live occupancy and case records have separate owners. | [CMS] |
| **Kubernetes** | A cluster manager that schedules and supervises container workloads across machines. Atoll has no Kubernetes driver. | [Cloud] |

## L

| Term | Meaning | Source |
|---|---|---|
| **Leaderboard** | A ranking of settled statistics for a game or season, with a defined way to break ties. | [Games] |
| **Lease** | A time-limited claim to a resource or responsibility that the current holder must renew to keep. | [Cloud] |
| **Ledger** | An ordered record of debits, credits and grants used to explain balances and prevent duplicate settlement. | [Games] |
| **Limbo** | A minimal waiting environment inside the proxy. Players stay connected and can see queue updates without a full game world. | [Network] |
| **Limit** | A ceiling on resource consumption or admitted work, such as memory per instance or players per match. | [Cloud] |
| **Listener** | A proxy entry point with its own connection settings and admission policy. In a game, a listener handles events until its owning match, phase or session ends. | [Network], [Games] |
| **Live support** | Private, two-way help between a player using `/support` and staff working in Studio. | [Moderation] |
| **Load test** | A repeatable exercise that drives a specified amount of work through a system and measures capacity, latency and resource use. | [Runtime] |
| **Loadout** | The equipment and slot layout a player selects from the choices a kit allows. | [Games] |
| **Lobby** | A playable hub where players arrive, meet, select a game or return after a match. | [Network] |
| **Lobby distro** | A server profile that uses a read-only map and omits costly simulation such as terrain generation and natural mob spawning. | [Runtime] |
| **Locale** | A language and optional regional variant used to choose text and formatting. | [CMS] |
| **Locale fallback** | The ordered alternatives used when a translation is missing, from a broader language choice to network and packaged defaults. | [CMS] |
| **Localization** | Supplying text and presentation suited to a particular locale. | [CMS] |
| **Locator** | A named attachment point on a model for positioning an effect or another object. | [Content] |
| **LOD (level of detail)** | How much geometry the viewer uses to show an area, from detailed nearby blocks to simplified distant terrain. | [Maps] |
| **Logical ID** | The permanent identifier that gameplay and saved data use for a content entry. Renaming its key or changing its carrier leaves the ID intact. | [Content], [CMS] |
| **Loot** | Items or rewards selected from a game’s drop rules, sometimes using weighted probabilities. | [Games] |
| **Lore** | Descriptive lines shown in an item’s tooltip. | [Content] |

## M

| Term | Meaning | Source |
|---|---|---|
| **Maintenance mode** | A temporary policy restricting new arrivals while operators work on the network or a destination. | [Network] |
| **Manifest** | An inventory of exact revisions, files, digests, dependencies and compatibility requirements that together describe a reproducible snapshot or release. | [CMS] |
| **Map** | An authored world project with terrain, gameplay metadata, assets and a history of reviews and releases. | [Maps] |
| **Map diff** | A comparison that separates changes to terrain, entities, metadata and the assets used to draw them. | [Maps] |
| **Map metadata** | Versioned gameplay information about a map, such as bounds, supported teams, spawns, regions and objectives. | [Maps] |
| **Map release** | An approved, deployable map snapshot with exact metadata, asset revisions and compatibility requirements. | [Maps] |
| **Map snapshot** | An immutable record of a world at one revision. Its manifest identifies the stored chunks, entities, metadata and dependencies needed to reproduce it. | [Maps] |
| **Map store** | The catalog and content-addressed storage that keep immutable map revisions, their metadata and the objects they reference. | [Maps] |
| **Map variant** | A playable version of a map suited to a particular roster size, team layout or game mode. | [Games], [Maps] |
| **Marker** | A named point, line or shape drawn in the map viewer, optionally linked to a gameplay object. | [Maps] |
| **Mask** | A condition that selects which positions within an edit may change, such as positions containing stone. | [Maps] |
| **Match** | One isolated run of a game with its own roster, seed, release, state and timers. It is the unit the game host executes. | [Games] |
| **Match lease** | A generation-bound claim authorizing a runtime to report readiness, accept arrivals and complete or release a particular match. | [Games] |
| **Match result** | The immutable record of a finished match’s outcome, participants and statistics. | [Games] |
| **Matchmaking** | Combining eligible tickets into a roster that fits the mode, party, team, rating and latency rules, then securing an arena. | [Network] |
| **MCP (Model Context Protocol)** | The interface through which AI clients discover authorized tools, read resources and use prompts to carry out Atoll workflows. | [AI] |
| **MCP prompt** | A reusable set of workflow instructions. Using a prompt grants no extra permissions. | [AI] |
| **MCP resource** | An authorized piece of context, such as a schema, health snapshot or test result, that an agent can read. | [AI] |
| **MCP server** | The Atoll service that exposes permission-filtered tools, resources and prompts to connected AI clients. | [AI] |
| **MCP tool** | A callable operation exposed to an MCP client with typed inputs and results. | [AI] |
| **Menu** | An interactive view built from inventory slots, with server-validated actions, navigation and localized labels. | [Content] |
| **Mesh** | The vertices and faces used to draw blocks and decorations as geometry. | [Maps] |
| **Mesher** | The worker that converts world data, models and pack textures into renderable geometry for map tiles. | [Maps] |
| **Message bundle** | A group of named messages with translations and expected placeholder types. | [CMS] |
| **Metric** | A numerical observation, such as tick duration or queue length, recorded over time for operational review. | [Platform] |
| **Migration** | A versioned conversion of stored data or authored content to a new format, with checks for lost or incompatible records. | [CMS] |
| **Minigame** | A bounded game that can be played repeatedly as separate matches, often on resettable arena maps. | [Games] |
| **Mob** | A simulated creature whose definition can supply a model, attributes, AI goals, spawn rules and drops. | [Content] |
| **Mode** | A selectable ruleset and matchmaking configuration, such as a game offered for solo players or teams. | [Games] |
| **Model** | The shape, textures and optional moving parts that describe how an object looks. | [Content] |
| **Model IR (intermediate representation)** | The shared internal form of imported geometry, bone relationships, texture coordinates and animations used by the compiler and preview. | [Content] |
| **Moderator** | A staff member authorized to investigate reports and take specified actions within a defined scope. | [Moderation] |
| **MOTD (message of the day)** | The short description players see in the Minecraft server list before joining. | [CMS] |
| **Mutation** | An operation that changes stored or live state and therefore requires authorization and an audit record. | [AI] |
| **Mute** | A time-limited or ongoing restriction on sending messages in specified channels. | [Moderation] |

## N

| Term | Meaning | Source |
|---|---|---|
| **Namespace** | The prefix that groups related keys and keeps different authors or content families from colliding. | [CMS] |
| **Namespaced key** | A human-readable name qualified by its owner or content family, such as `harbor:lantern`, to avoid naming collisions. | [CMS] |
| **NBT (Named Binary Tag)** | Minecraft’s structured binary data format for saved records such as chunks and block entities. | [Maps] |
| **Negative space** | A spacing glyph with a negative advance that lets the next text or image overlap an earlier element. | [Content] |
| **Network** | A set of servers, proxies, players and content managed together under shared policies and a common resource budget. | [Cloud] |
| **Node** | A physical or virtual machine on which Atoll can schedule server processes. | [Cloud] |
| **Node agent** | The service on a node that reserves resources, supervises processes and reports their health, logs and usage. | [Cloud] |
| **NPC (non-player character)** | A character controlled by the game that can present dialogue, respond to clicks or trigger operations. | [Content] |

## O

| Term | Meaning | Source |
|---|---|---|
| **Objective** | A goal with measurable progress, such as capturing a point, that can contribute to scoring or victory. | [Games] |
| **Observability** | The logs, traces, metrics and profiling information operators use to understand behavior and investigate failures. | [Platform] |
| **Observed state** | What nodes and running servers most recently reported, including health, occupancy and active versions. | [Cloud] |
| **Occupancy** | The number of confirmed arrivals currently using capacity. Pending reservations are counted separately when computing free seats. | [Network] |
| **Offline cache** | The local copy of verified manifests and assets a consumer may use while disconnected, subject to freshness checks. | [CMS] |
| **Offline delivery** | Holding durable support messages until the recipient returns, then delivering them in sequence. | [Moderation] |
| **Online mode** | A login policy under which the proxy verifies the player’s Java Edition account with the official session service. | [Network] |
| **OpenAPI** | The machine-readable description of Atoll’s HTTP routes, data types and responses. | [AI] |
| **Operation** | A named, typed query or action with one definition of its inputs, result, permissions, risk and retry behavior across clients. | [AI] |
| **Operation registry** | The shared catalog from which Atoll exposes API routes, command-line commands, Studio actions and MCP tools. | [AI] |
| **Operational state** | Live or durable facts about a running network, such as sessions, sanctions and match results. Publishing content does not overwrite these records. | [CMS] |
| **Optimistic concurrency** | Saving only when the version a caller edited is still current, so an overlapping edit can be resolved explicitly. | [CMS] |
| **Outbox** | Durable records of work to deliver after a change commits, saved in the same transaction so a restart cannot lose the notification. | [Platform] |
| **Overlay** | An instance’s private changes over a shared base world. Discarding the overlay restores the base terrain. | [Runtime] |
| **Override** | A target-specific setting that takes precedence over a shared default and appears in the effective configuration. | [CMS] |

## P

| Term | Meaning | Source |
|---|---|---|
| **Pack application** | The client’s confirmation that a specific resource pack has loaded successfully. Accepting an offer or finishing the download is insufficient. | [Content] |
| **Pack compiler** | The builder that resolves content references, allocates carriers, merges inputs and emits reproducible archives for each target profile. | [Content] |
| **Pack format** | The version of the resource pack layout and features understood by a target client. | [Content] |
| **Pack host** | Atoll’s embedded HTTP service for delivering immutable resource pack archives to clients. | [Content] |
| **Pack push** | An offer sent to a client identifying a pack, its download location, expected hash and whether it is required. | [Content] |
| **Palette** | A local table of values, such as block states, that a chunk section or schematic refers to by index. | [Maps] |
| **Paper** | A JVM-based Minecraft Java server used here as an example of a conventional game process. | [Vision] |
| **Parkour** | A movement challenge in which players navigate a course, used as the reference activity in the lobby. | [Games] |
| **Part** | A folder a team installs as a unit. It can bring types, state, facts, behavior, events, operations, recipes, Studio pages, texts, pack files and tests. | [Parts] |
| **Participant** | A player admitted to compete in a match and counted against its playing capacity. | [Games] |
| **Participant capacity** | The maximum number of active players permitted to compete, counted separately from spectators and total connections. | [Network] |
| **Particle** | A short-lived visual effect, such as a spark, sent to selected viewers at a world position. | [Content] |
| **Party** | Players who ask to travel or queue together, usually under one leader. A party can span multiple matches. | [Network] |
| **Pattern** | The material or weighted mixture a tool places at positions that pass the mask. | [Maps] |
| **Percentile (p50, p95, p99)** | A value at or below which the stated fraction of observations falls. A p95 of 40 ms means at least 95% of the observations took at most 40 ms. | [Runtime] |
| **Permission** | The authority required for an action, checked against the caller’s scoped capabilities. | [Platform] |
| **Phase** | A named state in a match’s lifecycle, such as countdown, fighting or results, with defined entry and exit behavior. | [Games] |
| **Physics policy** | The set of simulation updates an editing session permits, such as fluid movement, falling blocks or neighbor changes. | [Maps] |
| **Picking** | Resolving a click in the 3D viewer to a block, face or object in a particular revision. | [Maps] |
| **Pivot** | The point about which a bone or model part rotates or scales. | [Content] |
| **Placeholder** | A named, typed value filled into a message at display time, such as a queue position. | [CMS] |
| **Place** | A named point, region or destination used to choose subjects or locate effects. | [Parts] |
| **Placement** | The assignment of an instance to a compatible node with sufficient resources and access to the required data. | [Cloud] |
| **Placement (map)** | A saved occurrence of an asset with an identity, position, transform and pinned asset revision. | [Maps] |
| **Plan** | An immutable proposal binding exact inputs, target, expected versions, effects, risk and expiry to a digest for review. | [AI] |
| **Player profile** | A player’s durable, network-scoped record, independent of any one connection or match. | [Moderation] |
| **Player registry** | The authoritative directory linking player identities, profiles, linked accounts and sessions within a network. | [Moderation] |
| **Player-hour** | One player connected for one hour, or an equivalent total across players. Divide the cost for a period by connected player-hours in that period to compare hosting efficiency. | [Vision] |
| **Playtest** | A private run of a particular candidate with players or bots before publication. | [Games] |
| **Plot** | A bounded parcel of build space with its own members and edit permissions. | [Maps] |
| **Point of interest (POI)** | A world record marking a location used by game simulation, preserved alongside terrain during saves. | [Maps] |
| **Pool** | The set of candidate destinations a routing rule can choose from for a particular request. | [Network] |
| **Pose** | The combined transforms of a rig’s bones at one instant. | [Content] |
| **Pre-tick command queue** | A bounded list of validated actions the server handles before advancing the next simulation step. | [Runtime] |
| **Presence** | The network’s current view of whether a player is connected, queued, switching servers or playing, and where. | [Network] |
| **Principal** | The authenticated identity making a request, whether a human, service or delegated agent. | [Platform] |
| **Priority** | A ticket’s service class, combined with arrival order and waiting time to determine its place in a queue. | [Network] |
| **Privacy job** | A verified, resumable request to export or erase a player’s eligible records across registered subsystems. | [Moderation] |
| **Privacy registry** | The list of subsystems that hold player data and the procedures each provides for discovery, export, erasure and retention. | [Moderation] |
| **Private round** | A match restricted to invited players, with a host and an explicit policy for rewards and rematches. | [Network] |
| **Progression** | Persistent advancement across matches, such as experience, ranks or unlocks. | [Games] |
| **Project** | A collection of work managed together, such as a game or map and its assets, with its own access scope. | [Platform] |
| **Projection** | The portion of a snapshot a consumer is entitled and able to use. | [CMS] |
| **Promotion** | Taking already reviewed revisions and artifacts to another environment or channel after checking its overrides and policy. | [CMS] |
| **Protocol facade** | The shared Rust interface that keeps the proxy, waiting room and test bots on the same pinned Java wire format. | [Crates] |
| **Protocol pin** | The precise Java Edition wire version a build accepts, shared by its proxy, servers and bots. | [Runtime] |
| **Provenance** | A record of where an asset or artifact came from, which inputs produced it and what use or redistribution is permitted. | [Platform] |
| **Provider** | The local or remote service that runs a chosen AI model under the operator’s data and spending limits. | [AI] |
| **Provisioning** | Making capacity available, for example by starting a process on an existing node or adding a machine. | [Cloud] |
| **Proxy** | The network entry service that authenticates players, manages client connections and forwards traffic to game servers. | [Network] |
| **Publication** | Committing a validated release and advancing its environment head and generation together. Consumers then receive the update. | [CMS] |
| **Published pack** | The resource pack built from one content release and made downloadable for players. It carries the ID of that content release. | [CMS] |
| **Pumpkin** | The Rust Minecraft server engine embedded by Atoll at a pinned upstream revision. | [Runtime] |

## Q

| Term | Meaning | Source |
|---|---|---|
| **Queue** | An ordered set of tickets waiting for network admission, a mode or a suitable match. | [Network] |
| **Queue aging** | Increasing a ticket’s effective priority as it waits to reduce the risk of indefinite delay. | [Network] |
| **Queue ticket** | A record of a player’s or party’s place and preferences in a queue. It preserves ordering but holds no seat. | [Network] |
| **Quick join** | A request for routing to select a suitable game or waiting room without a player choosing a specific replica. | [Network] |
| **Quota** | A budget shared by a scope such as a network or environment, limiting the total resources its workloads can claim. | [Cloud] |

## R

| Term | Meaning | Source |
|---|---|---|
| **Rate limit** | A cap on how often a given action can be attempted within a time window. | [Moderation] |
| **Rating** | A value used to find opponents of similar skill. A matchmaker can widen the permitted range as a ticket ages. | [Network] |
| **RBAC (role-based access control)** | A way to assign permissions by giving an identity one or more roles with defined capabilities. | [Platform] |
| **Read-only world** | A world whose stored source data cannot be changed by the running server, including during load and conversion. | [Runtime] |
| **Readiness** | The signal that the server has loaded compatible content and worlds, ticked successfully and can accept its assigned work. | [Cloud] |
| **Receipt** | The saved result of a request, including identifiers needed to trace it, follow a job or recognize a retry. | [AI] |
| **Recipe** | A saved connection of concepts with named inputs and outputs, permanent step and connection IDs and replaceable inner recipes. | [Parts] |
| **Reconciliation** | Repeatedly comparing desired and observed state and doing only the work still needed. Starting instances count as work in progress. | [Cloud] |
| **Reconnect grace** | The interval during which a disconnected player may recover eligible party, queue or match state. | [Network] |
| **Reconnect grant** | A short-lived right to request return to a previous queue or match, subject to current policy and runtime checks. | [Network] |
| **Recovery point objective (RPO)** | The maximum amount of recent work a team is prepared to lose in a recovery, expressed as a time interval. | [Cloud] |
| **Recovery time objective (RTO)** | The target time from service disruption to a usable restored service. | [Cloud] |
| **Redaction** | Removing or masking sensitive information before showing, logging, exporting or sending a record. | [Moderation] |
| **redb** | The embedded transactional database used for Atoll’s local metadata and indexes. | [Platform] |
| **Region** | A bounded gameplay area with rules or tags. In world storage, a region is a grouping of chunks in a file or index. | [Maps] |
| **Region file** | A world storage file containing an index and data for a group of chunks. | [Maps] |
| **Registry** | A lookup table that resolves logical IDs to validated definitions and their current runtime representations. | [Content] |
| **Regression gate** | An automated check that flags a build when its behavior or measured cost falls outside an agreed tolerance. | [Runtime] |
| **Release** | An immutable set of resolved revisions and artifacts that can be deployed together. Its manifest records precisely what was selected. | [CMS] |
| **Release candidate** | A frozen set of revisions and artifacts submitted for validation and review. Approval binds to the exact manifest digest. | [CMS], [Maps] |
| **Release channel** | A named pointer such as preview or production that selects the map release for future allocations. | [Maps] |
| **Replay** | Reproducing game decisions from recorded inputs, versions, seed and authoritative responses. | [Games] |
| **Replica** | One copy counted toward a group’s requested capacity. An instance is the specific process fulfilling that role. | [Cloud] |
| **Replica generation** | A version assigned to one lifetime of a replica so that a replacement can reject stale reservations and reports. | [Cloud] |
| **Report** | A player’s allegation about an incident, submitted through `/report` or a profile action. It starts or contributes to an investigation. | [Moderation] |
| **Requeue** | Returning eligible players to a waiting line after a failed allocation or at their request after a match. | [Network] |
| **Required pack** | A resource pack that a particular client must confirm as applied before entering the dependent experience. | [Content] |
| **Reservation authority** | The service that checks and commits seat allocations across all proxies so two callers cannot reserve the same final seat. | [Network] |
| **Reset** | Returning a used world instance to a joinable base state by clearing changes, transient entities and pending work. | [Runtime] |
| **Resource budget** | The CPU, memory, storage or work allowance for a particular workload, including any extra room it needs during startup. | [Cloud] |
| **Resource pack** | A versioned bundle of client assets and definitions for textures, models, sounds, fonts and other presentation. | [Content] |
| **Resource profile** | A template’s description of the resources needed to start and run one instance. | [Cloud] |
| **Resource request** | The capacity a scheduler sets aside for a workload. Actual usage can be higher or lower. | [Cloud] |
| **REST** | The HTTP request and response interface for invoking operations and reading resources. | [AI] |
| **Restore** | Recovering durable state and artifacts from a verified backup. A content restore instead creates a new revision or generation from retained history. | [Cloud], [CMS] |
| **Retention** | The rules for how long a category of records is kept, when it expires and which exceptions need review. | [Moderation] |
| **Review** | Inspection of a specific candidate, its changes and their impact before a reviewer accepts it or asks for edits. | [CMS] |
| **Revision** | One saved, immutable version of an individual object, with its parent, schema and digest. | [CMS] |
| **Revocation** | Ending a sanction or grant before its normal expiry while keeping the decision history. Other applicable restrictions remain in force. | [Moderation] |
| **Reward** | A defined grant a player earns from an eligible game outcome or action. | [Games] |
| **Rich text** | A structured message containing formatted spans, typed placeholders or permitted interactions. | [CMS] |
| **Rig** | A hierarchy of bones and attached model parts that can be posed and animated as one character or object. | [Content] |
| **Right** | Authority for a subject to read or act on a resource within a scope, checked at execution. | [Parts] |
| **Risk level** | The classification of an operation’s potential impact that determines which checks or approvals it requires. | [AI] |
| **Role** | A named set of capabilities that can be assigned within a scope, such as builder or reviewer. | [Platform] |
| **Rollback** | Selecting a retained, compatible release again in a new generation. Intervening history and durable player progress remain intact. | [CMS] |
| **Rolling deployment** | Replacing instances in batches, checking new ones for readiness and draining old ones before stopping them. | [Cloud] |
| **Rollout** | The process of introducing a deployment to selected instances and widening it as health checks succeed. | [Roadmap] |
| **Roster** | The set of players assigned to one match, including their roles and team membership. | [Games] |
| **Round** | One repeatable segment of a match with its own start and outcome. A match can span several rounds. | [Games] |
| **Route simulation** | Evaluating a routing policy against a snapshot to explain choices and exclusions without moving anyone. | [Network] |
| **Routing** | Choosing an eligible destination or fallback for a player or party under the current policy. | [Network] |
| **Routing rule** | A versioned condition and destination strategy, such as choosing the least occupied compatible lobby for a new arrival. | [Network] |
| **RSS (resident set size)** | The memory currently resident in physical RAM for a process. Shared pages may appear in several processes’ RSS measurements. | [Runtime] |
| **RTT (round-trip time)** | The elapsed time for a request to reach a destination and its response to return. | [Network] |
| **Runtime** | The server code that runs the world simulation, integrates Atoll content and hosts gameplay. | [Runtime] |
| **Runtime capability** | A feature the current distro can provide, such as world generation or saving. A release must declare which features it needs. | [Runtime] |
| **Runtime profile** | The settings that activate or disable available subsystems for a running server. | [Runtime] |

## S

| Term | Meaning | Source |
|---|---|---|
| **Sanction** | A recorded moderation decision such as a warning, kick, mute or ban, with a subject, issuer, case, reason, policy, scope and duration. | [Moderation] |
| **Sandbox** | The isolation boundary that limits a game’s available interfaces and resource use and contains failures within its match. | [Games] |
| **Scaffolder** | The tool that turns a game template into an editable project with generated bindings, a build and runnable tests. | [Games] |
| **Scale out** | Adding capacity on more nodes when the existing machines cannot meet demand or a placement policy requires separate hosts. | [Cloud] |
| **Scale to zero** | Stopping the last idle replica while keeping the group definition and a way to receive fresh demand. | [Cloud] |
| **Scaling policy** | The rules that turn demand, schedules and spare-capacity targets into a desired number of replicas. | [Cloud] |
| **Scenario runner** | The test harness that drives scripted clients, controls test timing and checks expected outcomes. | [Crates] |
| **Scene** | A cancellable sequence of coordinated actions for selected viewers, such as actor movement, music, particles and interface changes. | [Content] |
| **Scheduler** | The part of the controller that chooses a node for each instance using current capacity and placement rules. | [Cloud] |
| **Scheduling delay** | How late a simulation tick begins relative to its planned start. | [Runtime] |
| **Schema** | A versioned contract for an entry’s fields, types and validation rules. | [CMS] |
| **Schematic** | A reusable selection of blocks, block entities and supported entities that can be transformed and pasted into a world. | [Maps] |
| **Scope** | The boundary within which a grant or action applies, such as a network, project, environment or resource. | [Platform] |
| **Scoped token** | An expiring credential limited to particular permissions, resources and intended recipients. | [Platform] |
| **Score** | A value earned during play that can determine a round or match outcome. | [Games] |
| **Scoreboard** | A collection of objectives and scores that can drive visible rankings or a sidebar. | [Games] |
| **SDK (software development kit)** | A library and tools for building against a defined interface, such as the game SDK or a client for published content. | [Crates], [Games] |
| **Season** | A named time window used to group statistics and rankings. | [Games] |
| **Seat** | One place of a particular kind, such as participant or spectator, within a destination’s capacity. | [Network] |
| **Seat reservation** | An expiring hold for named players on a specific replica generation. Confirmed arrival redeems the hold once, while failure or expiry frees the seats. | [Network] |
| **Seed** | The recorded starting value used to reproduce pseudorandom choices such as team balancing or a brush pattern. | [Games] |
| **Selection** | The spatial bounds a builder chooses as input to an edit, before masks and permission checks. | [Maps] |
| **Semantic diff** | A comparison that explains which values, bindings, assets and dependent objects changed between revisions. | [CMS] |
| **Separation of duties** | Requiring different authorized people to make specific decisions, such as imposing a sanction and reviewing its appeal. | [Moderation] |
| **Server** | A running Minecraft game service that hosts a world for connected players. The node is the machine on which it runs. | [Runtime], [Cloud] |
| **Server group** | The full name for a group of server replicas with a common policy. | [Cloud] |
| **Server list** | The client’s pre-login view of a network, including its description, advertised version and displayed player count. | [Network] |
| **Server template** | The template a group uses to start replicas, distinct from a game template used to create an authoring project. | [Cloud] |
| **Service (part)** | A Rust WebAssembly component that handles a network event or operation and returns proposals for the host to check. | [Parts] |
| **Session** | One authenticated period of activity for a player or staff member. A player session can span several backends. | [Network] |
| **Session epoch** | An increasing ownership number that prevents an earlier proxy from acting for a session after a handoff. | [Network] |
| **Session owner** | The single proxy authorized to move a live player or remove that player’s presence. | [Network] |
| **Settlement** | Committing a match result and its statistics, rewards and ledger changes together so a retry cannot grant them twice. | [Games] |
| **Shader** | An optional graphics program used for client visual effects when the target profile supports it. | [Content] |
| **Sidebar** | A compact, ordered display beside the play area, often bound to scores, team status or timers. | [CMS] |
| **Signed chat** | Player chat with originating message and signature data preserved separately from the text displayed to recipients. | [Moderation] |
| **Simulation distance** | The radius around players, in chunks, within which the server actively simulates the world. | [Runtime] |
| **Single writer** | The rule that only the current authorized owner can change a persistent world at a given time. | [Cloud] |
| **Snapshot** | A complete, consistent view of data at a known revision or generation, used as the starting point for later changes. | [CMS] |
| **Sound event** | A named playback definition that selects audio and settings such as volume, pitch, subtitles and distance falloff. | [Content] |
| **Spawn** | A named starting or arrival position with a dimension, facing direction and purpose, optionally assigned to a team. | [Maps] |
| **Spectate** | A staff action that observes a player through an authorized in-game character and restores the observer’s previous state afterward. | [Moderation] |
| **Spectator** | A player admitted to watch a match under separate interaction and capacity rules. | [Games] |
| **Stabilization window** | The period of sustained low demand required before removing idle capacity. | [Cloud] |
| **Staff console** | The Studio workspace for live player lookup, chat, case work, moderation and support. | [Moderation] |
| **Staff note** | An internal comment attached to a case or ticket that stays out of player replies and notifications. | [Moderation] |
| **Staging** | Preparing and verifying a release before activation. The name also refers to an environment used for pre-production checks. | [CMS] |
| **Stale plan** | A proposal whose expected state, dependencies or policy have changed since review. Applying it requires a fresh plan and any required approval. | [AI] |
| **Standard library** | The reusable game primitives supplied with the SDK, such as team management, timers, kits and objectives. | [Games] |
| **State** | A value with an owner, key, version and lifetime. The key can identify a player and a quest together. Changes require the version read by the recipe. | [Parts] |
| **State machine** | A set of named states and allowed transitions, used for tasks such as choosing an actor’s animation or advancing a match. | [Content], [Games] |
| **Statistic** | A recorded measure of play, such as completed matches, that can be aggregated across games or seasons. | [Games] |
| **Studio** | Atoll’s browser application for creating content, operating the network, reviewing releases and helping players. | [Platform] |
| **Subject** | A player, staff member, server or group that can own state, experience an event or receive an action. | [Parts] |
| **Subscription** | A continuing request for authorized event updates that can be stopped when the caller loses access. | [Platform] |
| **Support ticket** | The work record for a private help conversation, including its assignee, status, escalation and reopening history. | [Moderation] |
| **Survival distro** | A profile for persistent worlds with terrain generation, player saves and the vanilla simulation supported by the engine pin. | [Runtime] |

## T

| Term | Meaning | Source |
|---|---|---|
| **Tab list** | The in-game player list and its configurable text, grouping and presentation. | [CMS] |
| **Target profile** | The client version, pack format, available carriers and other constraints a compiler must satisfy for a given output. | [Content] |
| **Team** | A group of participants assigned to the same side within a match, subject to that mode’s size and balance rules. | [Games] |
| **Telemetry** | Measurements about runtime behavior and failures. Sending them to an external service is optional and disabled by default. | [Platform] |
| **Teleport** | Moving an authorized character to a verified destination, with success confirmed by the receiving server. | [Moderation] |
| **Template** | A reusable specification for starting a server, including its distro, configuration, content, pack, map and resource budget. Published template revisions are immutable. | [Cloud] |
| **Template revision** | One immutable version of a server template, pinned to exact runtime and content inputs. | [Cloud] |
| **Tenant** | An administrative boundary separating one organization’s resources, identities and permissions from another’s. | [Platform] |
| **Tern** | The optional assistant inside Studio, named after the seabird that navigators follow to find an atoll. It uses delegated operations to inspect state and prepare changes for review. | [AI] |
| **Tern modes** | Ask reads context, Draft prepares private proposals, Verify runs bounded checks and Operate prepares plans for review. | [AI] |
| **Test kit** | The bots, simulated clock and scenario runner used to exercise Atoll through repeatable tests. | [Roadmap] |
| **Thumbnail** | A small preview rendered from a known map revision, asset set and camera preset. | [Maps] |
| **Tick** | One step of the server simulation. At the target of 20 ticks per second, successive steps start 50 milliseconds apart. | [Runtime] |
| **Tick work** | The time spent executing one simulation step, including its final callbacks, measured separately from time waiting to start. | [Runtime] |
| **Tile** | An independently downloadable piece of a map preview at a particular level of detail. | [Maps] |
| **Timeline** | The ordered tracks and timed cues that determine when the parts of a scene or animation run. | [Content] |
| **Timer** | A scheduled callback owned by a match, phase or player session and cancelled when its owner ends. | [Games] |
| **Tombstone** | A record that permanently retires an ID while preserving references from retained revisions and releases. | [CMS] |
| **Toxicity triage** | Optional analysis of permitted, redacted messages to help staff prioritize possible abuse for human review. | [Moderation] |
| **TPS (ticks per second)** | The number of simulation steps a server completes per second. | [Runtime] |
| **Trace** | A set of correlated records that follows a request across components and shows where time was spent. | [Platform] |
| **Transaction** | A group of storage changes that commit together or leave the previous state intact. | [Platform] |
| **Transfer** | A Minecraft instruction that asks the client to make a new connection to another endpoint, typically during proxy replacement. | [Network] |
| **Transform** | The translation, rotation and scale of an object relative to its parent or the world. | [Content] |
| **Transition guard** | A condition that must pass before the host lets a match change phase. | [Games] |
| **Triage** | Sorting reports or conversations by urgency and routing them for review. AI can suggest priorities and summaries but cannot decide a sanction. | [Moderation] |
| **Trigger** | A defined event or spatial condition that can start a game action. | [Games] |

## U

| Term | Meaning | Source |
|---|---|---|
| **ULID** | A sortable unique identifier used for Atoll records. | [Platform] |
| **Undo** | Reversing a recorded edit while detecting later changes that would otherwise be overwritten. | [Maps] |
| **UUID** | A universally unique identifier used at Minecraft boundaries for objects such as player identities and pack offers. | [Platform] |
| **UV coordinates** | The two coordinates that map a point on a model’s surface to a location in a texture. | [Content] |

## V

| Term | Meaning | Source |
|---|---|---|
| **Vanilla** | The unmodified Minecraft client, built-in content or standard behavior for the selected version. | [Content] |
| **Velocity modern forwarding** | A protocol through which a backend checks that player identity information came from a trusted proxy for the current login. | [Network] |
| **Verification evidence** | A test record tied to exact inputs, runtime, scenario and outcome so a reviewer can tell which build was tested. | [AI] |
| **View** | A picture, text, form or control bound to authorized reads and actions in Studio or in the game. | [Parts] |
| **View distance** | The radius, measured in chunks, of terrain the server makes available to a player. | [Runtime] |
| **Viewer** | A player for whom the server tracks which actors, sounds, scenes or interface elements should be visible or audible. | [Content] |
| **Virtual clock** | A test clock advanced by the scenario runner so time-dependent rules can be checked without waiting in real time. | [Games] |
| **Void world** | A world created with empty terrain, useful for an initial boot or a build from scratch. | [Runtime] |
| **VPS (virtual private server)** | A rented virtual machine with a stated share of CPU, memory and storage. | [Cloud] |

## W

| Term | Meaning | Source |
|---|---|---|
| **Waiting room** | A mode-specific queue where eligible players wait for a game or a suitable roster, often while connected to limbo. | [Network] |
| **Warm pool** | Ready, unused capacity kept available so the next players or matches can start without waiting for a server to boot. | [Cloud] |
| **Warning** | A recorded notice to a player explaining a rule violation without automatically barring access. | [Moderation] |
| **WASI** | The set of system interfaces for WebAssembly used by the game SDK’s WASI Preview 2 build target. | [Crates] |
| **WASM (WebAssembly)** | The compilation target for Studio in the browser and for sandboxed game components in the server host. | [Crates] |
| **Wasmtime** | The WebAssembly runtime the game host uses to execute isolated game components. | [Games] |
| **WCAG AA** | The accessibility conformance level used for Studio’s checks on contrast, navigation and other interaction requirements. | [Platform] |
| **WebGPU and WebGL2** | The browser graphics interfaces used by the Studio map viewer, with WebGL2 as the fallback when WebGPU is unavailable. | [Maps] |
| **Webhook** | A signed notification delivered to an approved external service after a change commits, with retries tracked separately. | [CMS] |
| **WebSocket** | A persistent connection that lets Studio and other clients receive live events and acknowledge updates. | [AI] |
| **wgpu** | The Rust graphics library behind Studio’s 3D map renderer. | [Crates] |
| **Win condition** | A rule that determines when an objective, score or other outcome is enough for victory. | [Games] |
| **WIT (WebAssembly Interface Types)** | The language used to describe the typed calls and values exchanged between host and guest. | [Games] |
| **Workspace** | A writable working copy of a map branch where builders prepare the next checkpoint. | [Maps] |
| **World** | A Minecraft simulation space and its stored data, potentially spanning multiple dimensions. | [Maps] |
| **World data version** | The format identifier used to interpret saved world data, independent of the client protocol and resource pack format. | [Runtime] |
| **World generation** | Creating terrain and other world features for new chunks using the selected generator. | [Runtime] |
| **World instance** | A live copy or view of a world loaded for a specific server or match. Multiple instances can share one immutable source. | [Runtime] |
| **World lease** | A time-limited claim to use a world for a particular instance or match. Writable worlds admit only one active writer. | [Cloud], [Games] |
| **World session** | The period during which a project world is loaded for builders, including its active edits, visitors and save state. | [Maps] |
| **Writable world** | A world whose authorized owner can persist changes across restarts, subject to checkpoint and recovery rules. | [Runtime] |

## Sources

The vocabulary follows [`docs/ROADMAP.md`](ROADMAP.md) and [`docs/architecture/crate-map.md`](architecture/crate-map.md). [`docs/vision.md`](vision.md) defines the product targets. The detailed requirements cover each area below.

- [`docs/requirements/ai.md`](requirements/ai.md)
- [`docs/requirements/cloud.md`](requirements/cloud.md)
- [`docs/requirements/cms.md`](requirements/cms.md)
- [`docs/requirements/content.md`](requirements/content.md)
- [`docs/requirements/gameplay.md`](requirements/gameplay.md)
- [`docs/requirements/maps.md`](requirements/maps.md)
- [`docs/requirements/moderation.md`](requirements/moderation.md)
- [`docs/requirements/network.md`](requirements/network.md)
- [`docs/requirements/platform.md`](requirements/platform.md)
- [`docs/requirements/runtime.md`](requirements/runtime.md)

[AI]: requirements/ai.md
[Cloud]: requirements/cloud.md
[CMS]: requirements/cms.md
[Content]: requirements/content.md
[Games]: requirements/gameplay.md
[Maps]: requirements/maps.md
[Moderation]: requirements/moderation.md
[Network]: requirements/network.md
[Platform]: requirements/platform.md
[Runtime]: requirements/runtime.md
[Vision]: vision.md
[Parts]: adr/0015-parts-and-recipes.md
[Roadmap]: ROADMAP.md
[Crates]: architecture/crate-map.md
