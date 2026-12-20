# Network and player movement

The proxy keeps the client connection, routing decides where a player may go, and the destination confirms arrival. In `raphael-goetz/atoll/docs/architecture/crate-map.md` these responsibilities span `atoll-wire`, `atoll-proxy`, `atoll-routing`, `atoll-social` and the server adapter. Steps refer to `raphael-goetz/atoll/docs/ROADMAP.md`.

See [cloud](cloud.md) for replica lifecycle and scaling, [content](content.md) for pack response handling, [moderation](moderation.md) for sanctions and [runtime](runtime.md) for the distro benchmarks. Numeric workloads below are test inputs. Performance limits are provisional.

## Java connections and trust

The initial Java target is 26.4.1, protocol 779, from `Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/game_version.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/packet.rs`. Login and forwarding fixtures follow `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/login/encryption_response.rs`, `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/login/login_acknowledged.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/proxy/velocity.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-001 | MUST | Admit gameplay on the pinned Pumpkin Java protocol and return a localized rejection for unsupported versions while still answering status queries. | Test status and login with the pinned client and adjacent protocol numbers. | 7, 17 |
| NW-002 | MUST | Authenticate public clients in online mode and complete the pinned options, encryption and compression handshake before entering play. | Replay accepted and rejected login transcripts and join with a stock client with compression enabled and disabled. | 17, 20 |
| NW-003 | MUST | Admit backend connections only from trusted proxies with valid Velocity modern forwarding bound to the outstanding login query. | Test negotiated versions through version 4 and reject direct access, missing or unsolicited replies, bad integrity checks and mismatched query IDs. | 17 |
| NW-004 | MUST | Track client and backend protocol states, packet order, compression and encryption independently on each connection. | Replay login, configuration and play in both directions with different compression thresholds and inject out-of-phase packets. | 17, 18 |
| NW-005 | MUST | Limit frame and decompressed sizes, buffered bytes, login duration and work per connection, applying backpressure before queues overflow. | Stress slow readers, oversized frames and stalled logins alongside healthy clients and check bounds and continued progress. | 17, 30 |
| NW-006 | SHOULD | Keep blocking storage lookups and expensive extension work off network workers and enforce deadlines on both. | Stall a policy provider and verify that unrelated keepalives continue and affected requests time out safely. | 17, 51 |
| NW-007 | COULD | Allow an optional Rust protocol adapter to support additional versions behind a separate compatibility profile without widening the default Java listener. | Run login, chat, packs, switching and reconnect tests for each enabled profile and verify rejection when disabled. | 7, 17 |

## Backend switching and fallback

A regression fixture for an early configuration reply appears in `minekube/gate/pkg/edition/java/proxy/session_client_config_knownpacks_test.go`. Examples of switching and replay are in `minekube/gate/pkg/edition/java/proxy/switch.go` and `Shadowner/Infrarust/crates/infrarust-core/src/session/server_switch/replay.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-008 | MUST | Keep the authenticated client connection open across compatible switches and the old backend usable until the destination completes login and starts valid configuration. | Refuse destination login, then retry successfully and verify continuous play on the original client socket. | 18 |
| NW-009 | MUST | Await client acknowledgement during reconfiguration, replay bounded early replies exactly once and discard packets from superseded backends. | Send KnownPacks before attachment, delay the old disconnect and verify one complete registry exchange and successful movement. | 18 |
| NW-010 | MUST | Preserve secure-chat ordering and acknowledgements, client settings and plugin-channel registrations across switches. | Switch while chatting and changing settings, then compare signed-chat receipts and channel state on both sides. | 18, 83 |
| NW-011 | MUST | On a recoverable kick, backend crash or failed reconfiguration, try eligible lobbies in bounded order and enter built-in limbo if none succeeds. | Fault each switch phase, check fresh configuration after cutover and verify that failed destinations are never retried in a loop. | 18, 51 |
| NW-012 | MUST | Coordinate network pack offers at the proxy, reuse identical applied layers and gate destination entry on confirmed application of the required release. | Switch between shared and changed manifests and inject delayed acknowledgements, declines and duplicate offers. | 34, 57 |
| NW-013 | MUST | Offer a returning player the running match’s pinned pack set across a content promotion or rollback. | Publish a different manifest mid-match and compare reconnect and new-match offers against their respective pins. | 50, 57, 63 |

## Directory and routing policy

A directory snapshot can rank backends. Only a committed reservation authorizes a seat.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-014 | MUST | Track replica identity, generation, endpoint, lease, readiness, phase, capabilities, release and separate connection and participant limits and counts in the live directory. | Round-trip a registration with zero participants and another with unknown occupancy and reject stale updates after replacement. | 16, 17, 52 |
| NW-015 | MUST | Apply ordered directory updates without losing events during initial sync, reconnect or revision gaps. | Race a snapshot against registration, expiry and removal, drop an event and compare the recovered view with the authority. | 17, 56 |
| NW-016 | MUST | Compile validated, versioned rules over host, group, protocol, permissions, player and party state, purpose, game phase and compatible release. | Test overlapping rules in declared order and verify that an invalid publication leaves the previous revision active. | 51, 63 |
| NW-017 | MUST | Enforce the same sanctions, maintenance, access, capacity and queue checks for login, reconnect, quick join, party moves, follow, staff transfers and fallback. | Run allowed and denied fixtures through every path, including a direct destination request from limbo. | 51, 52, 53, 55, 82 |
| NW-018 | MUST | Exclude expired, offline, unready, incompatible, blocked, failed and draining destinations even if every replica is excluded. | Drain an entire group, expire a lease and present stale healthy snapshots while checking for zero new admissions. | 51, 52, 60 |
| NW-019 | MUST | Spread lobby traffic by weighted utilization including pending seats and favor the fullest compatible waiting game or shared arena that fits the request. | Replay unequal capacities, ties and pending party reservations and verify deterministic results on two proxies. | 51, 54, 56 |
| NW-020 | MUST | Simulate a route without changing live state and return the policy revision, matched rule, rejected candidates, capacity calculation, selected target and fallback order. | Compare simulation and live decisions on the same captured inputs and verify unchanged counters and tickets after simulation. | 51 |
| NW-021 | SHOULD | Let authorized runtimes request a move to an instance, a group or a player’s current destination and inspect its outcome. | Test each target against a moving or hidden player, a missing group and a full instance through the shared operations. | 51, 55, 56 |

## Reservations and session ownership

A session epoch identifies the current connection owner. A replica generation identifies one lifetime of a backend. They change independently.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-022 | MUST | Use one admission authority to check and reserve global and destination capacity atomically against occupied and held seats for the current phase, session epoch and replica generation. | Race 40 requests from three proxies against a round at 58 of 60 and verify exactly two admissions, then repeat with one global slot left. | 52, 56 |
| NW-023 | MUST | Distinguish participant, spectator and total connection capacity from the maximum displayed on the server list. | Fill participant slots, allow an authorized spectator within the total cap and vary the displayed maximum without changing admission. | 52, 65 |
| NW-024 | MUST | Let the runtime redeem an expiring reservation only for its named players and generation and convert reserved seats to occupancy once on confirmed arrival. | Race redemption, cancellation, timeout and replacement and check capacity after each outcome. | 16, 52 |
| NW-025 | MUST | Release seats on failure and reconcile uncertain arrivals by reservation ID before reserving another destination. | Drop an arrival acknowledgement while another player leaves and verify that unchanged heartbeat counts cannot cause duplicate allocation. | 52 |
| NW-026 | MUST | Commit at most one effect per request ID when a move, match allocation, readiness or completion request is replayed. | Replay each request 100 times across a coordinator restart and count movements, allocations and releases. | 52, 54, 56 |
| NW-027 | MUST | Give exactly one proxy ownership of each live session under a renewable lease and allow only the current owner epoch to execute directed moves or remove presence. | Race duplicate logins and deliver a delayed disconnect, command and renewal from the superseded owner. | 56 |
| NW-028 | MUST | Keep a shared directory across proxies that counts each player once and separates queued, connecting and playing sessions. | Reconnect a proxy after a partition and compare global and per-state totals with the authoritative session list. | 53, 56 |
| NW-029 | MUST | Preserve established play during loss of the authority and refuse new ownership or seat commitments until reconciliation succeeds. | Partition the coordinator during a match, attempt a competing admission and verify recovery without duplicate ownership. | 52, 56 |

## Limbo, queues and matchmaking

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-030 | MUST | Give waiting players keepalives, localized queue position and cancellation in the proxy’s built-in limbo. | Run with no backends, keep a bot connected, advance its displayed rank and cancel its ticket. | 18, 53 |
| NW-031 | MUST | Separate network admission, per-mode waiting rooms and matchmaking by eligibility, capacity and ticket state. | Exhaust each capacity independently and verify that a waiting-room invitation cannot bypass the network limit. | 53, 54 |
| NW-032 | MUST | Order admission tickets globally by priority and arrival sequence with configurable aging and restore their order across retries or reconnects within a grace period. | Advance a virtual clock across priority ties, aging, disconnect, proxy restart and grace expiry. | 53, 56 |
| NW-033 | MUST | Release a waiting player only after client readiness and a valid reservation, with bounded retries that retain the original ticket on transient failure. | Delay limbo configuration, fail a transfer repeatedly and verify no overlapping switches, skipped tickets or lost seats. | 52, 53 |
| NW-034 | SHOULD | Compute one rank snapshot per queue per update interval and publish only changed positions. | Profile a burst of arrivals and verify one ranking pass and no redundant notifications for unchanged positions. | 53 |
| NW-035 | MUST | Start, shorten, cancel and lock the waiting-room countdown using configured population thresholds and close admission before roster allocation. | Cross each threshold in both directions under a virtual clock and race a late join with the final tick. | 53, 54 |
| NW-036 | MUST | Partition tickets by mode, team shape, rules revision and compatible gameplay capabilities before selecting the oldest feasible roster. | Mix incompatible rules, team sizes and waiting ages and verify the chosen roster and reasons for deferral. | 54 |
| NW-037 | MUST | Check party membership revision and reserve all party seats together, preserving the ticket and explaining any incompatible fit. | Change the party during allocation and race two parties for the last team, checking that neither is silently split. | 52, 54, 55 |
| NW-038 | MUST | Claim the roster across queue memberships and reserve a dedicated instance or shared arena slot before announcing a match as ready. | Race competing modes, exhaust all arenas and verify that one player cannot start two matches. | 25, 54 |
| NW-039 | MUST | Require explicit runtime readiness for match start and return eligible tickets with their previous age if allocation or preparation fails. | Lose, delay and duplicate readiness messages across the startup deadline and check for stranded claims. | 54 |
| NW-040 | SHOULD | Widen a configured rating window with elapsed waiting time in ranked matchmaking while enforcing team size, party integrity and latency limits. | Use a virtual clock and a four-player roster with the highest-rated player joining last to test a provisional window of ±50 points widening by 25 every 10 seconds up to ±500. | 54 |
| NW-041 | SHOULD | Use the same allocator for challenges, private rounds and requeues with expiring invitations, host succession and an explicit replay reward policy. | Test invitation expiry, host departure, rematch lineage, unauthorized joins and disabled rewards. | 54, 55 |

## Social state and edge replacement

Transfer encoding and the 5 KiB login cookie limit come from `Pumpkin-MC/Pumpkin/crates/pumpkin-protocol/src/java/client/play/transfer.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-protocol/src/java/server/login/cookie_response.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-042 | MUST | Enforce friendship, block lists and presence visibility on cross-server invitations, lookups and follow requests. | Test a friend, stranger, hidden player and blocked sender across two servers, including a pending invite after a block. | 55 |
| NW-043 | MUST | Support party invitations, acceptance, departure, leader transfer and reconnect grace with versioned membership visible across proxies. | Race accept and revoke, disconnect the leader and verify convergence and expiry across two proxies. | 55, 56 |
| NW-044 | SHOULD | Limit automatic party following to eligible hubs and waiting games and leave active matches undisturbed. | Move a leader while members play, queue and spectate and check that only eligible members follow. | 55 |
| NW-045 | MUST | For planned proxy replacement, send native Transfer only to allowlisted destinations on capable clients with a short-lived opaque handoff cookie. | Drain an edge with a stock client, reject an unlisted target and verify safe reconnect behavior without Transfer support. | 57, 60 |
| NW-046 | MUST | Authenticate the player at the receiving proxy and atomically consume a single-use handoff bound to identity, destination, session epoch, expiry and reservation. | Reject replayed, expired, oversized and mismatched cookies and route missing references through ordinary admission. | 57 |
| NW-047 | MUST | After edge loss or migration, restore eligible queue or match state under a reconnect grant only after policy and runtime revalidation, otherwise offering a permitted lobby or queue. | Kill an edge, reconnect through another before and after grace expiry and repeat after the match ends or access changes. | 52, 56, 57 |

## Diagnostics and limits

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-048 | MUST | Expose redacted routing traces, occupancy, queue age, reservation failures, switch and pack latency, event-loop lag and memory pressure. | Inject failed moves and stalled sessions, trace each outcome and inspect metrics and logs for identifying values. | 51, 53, 56, 71 |
| NW-049 | MUST | Keep local route evaluation below a provisional 1 ms p99 with 1,000 replicas and 100 compiled rules, excluding authentication and network I/O. | Benchmark mixed eligible and rejected routes on documented hardware and publish the latency distribution and input set. | 51, 99 |
| NW-050 | SHOULD | Sustain 500 established synthetic Java sessions on a two-core proxy within a provisional 512 MiB resident memory budget. | Benchmark representative play, chunk traffic and switch bursts, publishing duration, traffic mix, saturation point and separate proxy and full-system memory. | 56, 99 |

## Friendships and group permissions

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| NW-051 | MUST | Support friend requests, acceptance, refusal, removal and blocking across proxies, clearing pending requests and reciprocal friendship when either player blocks the other. | Race acceptance against a block on another proxy, reconnect both players and verify consistent relationship state and a generic refusal to contact. | 55, 56 |
| NW-052 | SHOULD | Let party and clan leaders manage membership, invitations and group mutes within their group without overriding network restrictions. | Exercise a leader transfer, revoke a local mute during a network mute and attempt to moderate a different group. | 55, 83 |
