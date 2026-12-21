# Project status

_Last updated 21 December 2026._

The [roadmap](ROADMAP.md) tracks acceptance for each of the 100 steps. The
[crate map](architecture/crate-map.md) lists the workspace libraries and binaries.

## Landed on 21 December

- **Servers and Studio (71)**. Choose a network and open Server groups. Select
  an instance to inspect its health and files, run a console command or pause
  and resume live logs.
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
- **First parts** of steps 35, 37, 39, 43, 44, 55, 83 and 90.
- **UI v2:** the component library redesigned in the pixel studio style (dark-first, square corners,
  Jersey 10 and Tiny5 pixel faces, saturated tags, the pressable game button) across fourteen
  families: foundation, controls, advanced forms, display and feedback, tables and charts, network
  views, navigation and shell, overlays and toasts, panes, content editors, game maker widgets,
  support and moderation, motion and media, page sections. A polish pass added one overflow
  toolbar, phone layouts down to 320 px, one number formatter and a gallery family index.
- **CI:** test binaries are built without debug info; full debug info had filled the runner's disk.

## Work in progress

- **54**. Match parties to teams and reserve an arena slot or dedicated game.
- **Arena follow-up**. Deliver a verified, generation-specific native map
  snapshot to a managed arena process.

## Open roadmap work by area

| Area | Steps |
|---|---|
| Network manager | 54 matchmaking, 55 part B (proxy commands, invitations, following), 56 multi-proxy, 57 transfer and cookies, 59 multi-node scheduling, 60 rolling deploys |
| Server distros | 26 build, 27 survival, 28 dev, 30 benchmarks |
| Content creation | 35 part B (items in the engine), 36 item behaviors, 37 part B (blocks in the engine), 38 furniture, 39 part B (fonts and HUD delivery), 40 menus, 43 part B and 44 part B (rigs and animation in the engine), 45 hitboxes, 46 custom mobs, 47 sounds, 48 scenes and cinematics, 49 NPCs and holograms, 50 content hot reload |
| CMS and Studio | 72 content editor UI, 73 model and mob editor |
| Maps and building | 76 build tooling |
| Moderation and support | 83 part B (proxy and server chat dispatch, signed chat, switching), 84 reports and cases, 85 appeals, 86 live staff console, 87 live support, 88 Discord and webhooks, 89 AI moderation assist, 90 remaining dashboards for players, queues and support |
| Games | 91 game host, 92 SDK and standard library, 93 example games, 94 scaffolder |
| AI workflow | 95 final milestone (full tool catalog and end-to-end model workflows), 96 Studio copilot |
| Release | 97 operations hardening, 98 packaging and docs, 99 acceptance and cost report, 100 v0.1 and organization readiness |

## Known issues and follow-ups

- Moderation: staff-to-player hierarchy bindings are not modelled in the built-in roles yet.
- Network: runtime-requested moves (NW-021) are shared by steps 51, 55 and 56 and not implemented yet.
- Privacy: MD-051 and MD-052 are deferred; physical backup deletion belongs to step 97.
- Animation: the opt-in reference model corpus test stays ignored until a corpus is provided.
- Lobby: the full 200-bot comparison with the generic profile on the large map and optimized Linux
  measurements belong to step 30.
