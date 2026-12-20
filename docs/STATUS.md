# Project status

_Last updated: 20 December 2026._

Atoll follows the 100-step plan in [ROADMAP.md](ROADMAP.md). This page records what is done, what is
under construction on branches, and what comes next, so work can resume at any time.

## Summary

- `main`: 46 of 100 steps done, 10 partly done (first parts landed), 44 not started.
- CI: green. The last full run (fast checks and engine) passed on `4310087`; the later UI-only
  merge `4daeb45` passed the fast checks.
- Paused on 20 December 2026 at the weekly agent budget reserve; work resumes after the weekly reset.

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

## Under construction

Each branch below is pushed and needs its remaining work and the merge gate before it lands.

| Branch | Work | State | What is left |
|---|---|---|---|
| `step/34b-pack-push` | Step 34B: push the network's resource packs to players during configuration and live during play, with a backend gate, an optional vanilla item fallback and live replacement | Implementation complete and merged with main; 169 tests and all 26 proxy scenarios pass, including routing and sanctions | Repeat the 50-bot lobby join comparison with main on a quiet machine (the first run was taken under heavy load and showed the branch slower), wire pack offers into `atoll up`, check with an unmodified Java client, then squash and gate |

## Ready to start

- **Studio restyle on UI v2:** rebuild Overview, Maps, Operations and the Kraken pages with the new
  families (network views for the overview, panes for the console).
- **71** instances and logs UI.
- **Test binary consolidation:** one integration-test binary per crate, to cut disk use and link
  time locally and in CI.

## Open roadmap work by area

| Area | Steps |
|---|---|
| Network manager | 52 reservations, 53 queues, 54 matchmaking, 55 part B (proxy commands, invitations, following), 56 multi-proxy, 57 transfer and cookies, 58 autoscaling, 59 multi-node scheduling, 60 rolling deploys |
| Server distros | 25 arena, 26 build, 27 survival, 28 dev, 29 world instancing, 30 benchmarks |
| Content creation | 34 part B (pack push, in progress), 35 part B (items in the engine), 36 item behaviors, 37 part B (blocks in the engine), 38 furniture, 39 part B (fonts and HUD delivery), 40 menus, 43 part B and 44 part B (rigs and animation in the engine), 45 hitboxes, 46 custom mobs, 47 sounds, 48 scenes and cinematics, 49 NPCs and holograms, 50 content hot reload |
| CMS and Studio | 71 instances and logs UI, 72 content editor UI, 73 model and mob editor, 74 pack UI |
| Maps and building | 76 build tooling, 80 map diffs |
| Moderation and support | 83 part B (proxy and server chat dispatch, signed chat, switching), 84 reports and cases, 85 appeals, 86 live staff console, 87 live support, 88 Discord and webhooks, 89 AI moderation assist, 90 remaining dashboards for players, queues and support |
| Games | 91 game host, 92 SDK and standard library, 93 example games, 94 scaffolder |
| AI workflow | 95 final milestone (full tool catalog and end-to-end model workflows), 96 Studio copilot |
| Release | 97 operations hardening, 98 packaging and docs, 99 acceptance and cost report, 100 v0.1 and organization readiness |

## Known issues and follow-ups

- Studio: the content security policy blocks video playback; the Kraken pages still need a visual
  review in a browser.
- Docs: the crate map still lacks `atoll-import`, `atoll-chat`, `atoll-social`, `atoll-mapview` and
  `atoll-routing`.
- Moderation: staff-to-player hierarchy bindings are not modelled in the built-in roles yet.
- Network: runtime-requested moves (NW-021) are shared by steps 51, 55 and 56 and not implemented yet.
- Privacy: MD-051 and MD-052 are deferred; physical backup deletion belongs to step 97.
- Animation: the opt-in reference model corpus test stays ignored until a corpus is provided.
- Lobby: the full 200-bot comparison with the generic profile on the large map and optimized Linux
  measurements belong to step 30.
