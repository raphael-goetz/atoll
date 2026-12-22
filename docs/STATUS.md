# Project status

_Last updated 22 December 2026._

The [roadmap](ROADMAP.md) tracks acceptance for each of the 100 steps. The
[crate map](architecture/crate-map.md) lists the workspace libraries and binaries.

## Landed on 21 December

- **Servers and Studio (71)**. Choose a network and open Server groups. Select
  an instance to inspect its health and files, run a console command or pause
  and resume live logs. [Queues and matches](api/README.md) shows waiting
  time, deferrals and match progress. Select a room or match to open its
  server group or instance.
- **Arena worlds (25, 29)**. The [arena profile](architecture/distros.md#hosting-arena-matches)
  hosts multiple matches on isolated worlds. Private changes survive a chunk
  unload. Reset discards them and restores the immutable template. The control
  plane supports creating, resetting and closing a match on a running instance.
- **Resource packs (34)**. The proxy handles required and optional offers,
  client replies, timeouts and live replacement. A required offer gates entry
  to gameplay. Protocol bots cover the pack lifecycle. Manual verification with
  an unmodified Java client remains open.
- **Network capacity (52, 53, 58)**. Seat holds fence concurrent admissions
  and reconnects. Players can wait in limbo, see their position and cancel.
  Mode rooms close their rosters after a population-based countdown.
  [Scaling policies](architecture/autoscaling.md) account for players, seats,
  queues and warm capacity. Studio shows the planned effect of an override.
- **Map review (80)**. [Compare two revisions](architecture/map-review.md),
  jump to changed blocks, discuss a location and share a camera link. Recipients
  need their own read access. Preview jobs can render overhead and isometric
  thumbnails.
- **Pack Studio (74)**. [Check a saved draft](architecture/pack-studio.md),
  compare files and reservations against a previous build, review private
  ZIPs and publish a release. [Select the lobby pack](architecture/pack-hosting.md)
  at startup to see recent client responses. Remote players need an explicit
  pack host. Publication alone leaves the lobby unchanged.
- **Build projects (26)**. The [embedded host](architecture/distros.md#hosting-a-build-project)
  opens a shared creative world, checks branch and region permissions and saves
  a checkpoint on idle eviction. A standalone Build instance without a project
  provider admits spectators only.
- **Survival (27)**. New [Survival worlds](architecture/distros.md#running-survival)
  use normal overworld terrain. Existing worlds retain their saved generators.
  The server saves terrain and player inventories across restarts. Nether and
  End travel remain unavailable.
- **Matchmaking (54)**. [Managed rooms](../crates/atoll-control/README.md#managed-matchmaking)
  keep parties together across team assignments. A dedicated round or shared
  arena slot must confirm readiness before play. The host supplies rating and
  latency for ranked modes. Each match is limited to 16 seats.
- **Social commands (55)**. Players on authenticated listeners can manage
  [friends, parties and visibility](../crates/atoll-proxy/README.md#player-social-commands)
  across servers. Eligible party members can follow their leader between
  lobbies and waiting games. Active matches stay in place.
- **Multiple proxies (56)**. [Independent listeners](../crates/atoll-proxy/README.md#multiple-proxy-processes)
  can share an authoritative directory, session leases and seat counts.
  During a partition, established players keep playing and new admissions
  pause until reconciliation. The local launcher still starts one listener.
- **Listener replacement (57)**. A trusted host can [drain a listener](../crates/atoll-proxy/README.md#planned-listener-replacement)
  and offer a move to an approved endpoint. The receiving proxy authenticates
  the client again, checks the single-use handoff and requires a fresh pack
  response. Tests use two listeners, a local account verifier and encrypted
  protocol clients. A stock Java client check remains open.
- **Managed maps**. Each new arena generation verifies its assigned map
  before opening. Delivery requires native regions with inspectable spawn
  chunks and supports up to 8 MiB of decoded objects.
- **Multi-node scheduling (59)**. [Placement policies](architecture/autoscaling.md#placement-across-existing-hosts)
  enforce inventory freshness, host labels, architecture, link and disk
  thresholds and failure domains. Starts reserve peak CPU and memory. A
  disconnected host retains its reservations. Writable worlds remain pinned
  to their original host until a separate fenced recovery.
- **Reports and cases (84)**. `/report <player> <reason>` and the
  `moderation.case.*` operations open [cases](architecture/cases.md) with a
  timeline, comments and a resolution. Two staff members claiming at once
  leave exactly one owner. A report freezes the chat evidence it refers to.
  Evidence is erased after its retention period and the case after the audit
  period; open cases and holds defer both.
- **Appeals (85)**. A sanctioned player appeals their own sanction with
  `/appeal`, which works while muted or confined, or from a linked web
  session while banned. The appeal reopens the sanction's [case](architecture/appeals.md).
  The staff members who issued the sanction can never claim or decide it.
  A reduction or lift is an ordinary sanction decision, so live sessions and
  logins follow it at once. Appeal texts follow the privacy registry.
- **Custom blocks in the engine (37, part)**. A managed server installs the
  blocks of its release after the engine starts. Players place them, other
  players see the substituted state and hear the place sound, and the blocks
  survive a restart. Without the pack a client sees the block's declared
  fallback. `block.allocations` lists each active appearance. Breaking a
  custom block, with its drop and sound, has no passing test yet. See the
  [block runtime](architecture/block-runtime.md).
- **Chat pipeline (83, proxy part)**. Chat on a proxy runs through one
  [pipeline](architecture/chat.md): channels, filters, rate limits, delivery
  outcomes and evidence buffers. The proxy drops chat signatures and delivers
  unsigned chat. A relay between proxies and chat that game servers produce
  themselves remain open.

## Landed on main on 20 December

- **Distros:** step 23 (distro framework) and step 24 (lobby distro: immutable published snapshots,
  shared chunk encoding, precomputed configuration; at 50 bots a join costs 95% less CPU and the
  server uses 52% less memory than the generic profile).
- **CMS:** step 66 (built-in content types II), 67 (webhooks), 68 (Octopus importer) and 69 (Kraken
  in Studio: schema designer and registration, entry editor, review with diffs, release and promote).
- **Network manager:** step 51 (routing rules: compiled, versioned policies over host, group,
  player and party state, game phase and client version; every decision explains the matched rule
  and each rejected destination; `routing.simulate` answers like a live join without changing state;
  one decision over 500 rejected replicas takes 193 µs at p99).
- **Maps:** step 79 (3D map browser, including saving marker edits as map revisions).
- **Moderation:** step 82 (sanctions enforced network-wide at login, transfer and live; a live ban
  disconnects in 36 ms at p99 on two proxies; `atoll up` enforces out of the box).
- **Demo:** step 20 (the M2 demo).
- **Actors:** steps 43 and 44 (a released rig as one item display entity per bone with per-viewer
  tracking; animation with blending, state machines and keyframe events; spawn, play, stop and
  remove operations).
- **AI workflow:** step 95 (MCP v1: the tool catalog, resources and prompts with plan and apply,
  approval tokens and audit; checked with Claude Code and Codex as real clients).
- **Rolling deployments:** step 60 ([group rollouts](architecture/rollouts.md) with canaries and
  bounded batches across hosts; proxies move lobby sessions using seat reservations; active matches
  finish before shutdown; health failures trigger rollback; writable worlds restart in place after
  a checkpoint and confirmed exit; protected steps require staff review).
- **First parts** of steps 35, 37, 39, 55, 83 and 90.
- **UI v2:** the component library redesigned in the pixel studio style (dark-first, square corners,
  Jersey 10 and Tiny5 pixel faces, saturated tags, the pressable game button) across fourteen
  families: foundation, controls, advanced forms, display and feedback, tables and charts, network
  views, navigation and shell, overlays and toasts, panes, content editors, game maker widgets,
  support and moderation, motion and media, page sections. A polish pass added one overflow
  toolbar, phone layouts down to 320 px, one number formatter and a gallery family index.
- **CI:** test binaries are built without debug info; full debug info had filled the runner's disk.

## Open roadmap work by area

| Area | Steps |
|---|---|
| Server distros | 28 dev, 30 benchmarks |
| Content creation | 35 part B (items in the engine), 36 item behaviors, 38 furniture, 39 part B (fonts and HUD delivery), 40 menus, 45 hitboxes, 46 custom mobs, 47 sounds, 48 scenes and cinematics, 49 NPCs and holograms, 50 content hot reload |
| CMS and Studio | 72 content editor UI, 73 model and mob editor |
| Maps and building | 76 build tooling |
| Moderation and support | 83 part B (chat across proxies, chat that game servers produce themselves), 86 live staff console, 87 live support, 88 Discord and webhooks, 89 AI moderation assist, 90 remaining dashboards for players, queues and support |
| Games | 93 example games, 94 scaffolder |
| AI workflow | 96 Tern (Studio assistant) |
| Release | 97 part B (recovery gaps, see below), 99 acceptance and cost report, 100 v0.1 and organization readiness |

## Known issues and follow-ups

- Moderation: staff-to-player hierarchy bindings are not modelled in the built-in roles yet.
- Network: runtime-requested moves (NW-021) are shared by steps 51, 55 and 56 and not implemented yet.
- Privacy: MD-051 and MD-052 are deferred.
- Operations hardening (step 97) is not finished. Backups, restore, retention, service secrets and store
  migrations are merged. A review of the step's requirements on 22 December found these gaps by reading
  the code; none has been reproduced in a test yet:
  - A running persistent world is checkpointed only when its server drains, so scheduled backups hold the
    world as of its last shutdown. Stop a survival server before you rely on a backup of it.
  - A checkpoint published while a backup runs can produce a generation that does not restore, and
    `backup.verify` does not notice.
  - Retention and erasure expiry stop running while backups fail or are disabled. A repository that
    reached its storage limit stays stopped until an owner runs `backup.prune`.
  - Restoring a generation from before a privacy erasure brings the erased data back; nothing replays
    the erasure yet.
  - Service secrets can be stored, scoped and rotated, but no game server or proxy can read one yet.
  - The `rollback` path the upgrade guide describes for store migrations is refused by the older binary.
    No migration exists yet, so nothing is affected today.
  - Not built: replication of backups to an S3-compatible destination (CL-042) and metrics export
    (CL-046). The optional container and Kubernetes/Agones drivers (CL-037) were dropped from the step.
- Animation: the opt-in reference model corpus test stays ignored until a corpus is provided.
- Lobby: the full 200-bot comparison with the generic profile on the large map and optimized Linux
  measurements belong to step 30.
