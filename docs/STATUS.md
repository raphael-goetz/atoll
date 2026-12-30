# Project status

_Last updated 30 December 2026. Historical test results describe the builds available on the dates shown._

The [roadmap](ROADMAP.md) tracks acceptance for each of the 100 steps. The
[crate map](architecture/crate-map.md) lists the workspace libraries and binaries.

## Landed on 30 December

- **Open to everybody**. The [repository](https://github.com/raphael-goetz/atoll) is public with its whole
  history. The [landing page and the guide](https://raphael-goetz.github.io/atoll/) are online, and a change
  on `main` that they show [rebuilds them on GitHub](development/ci.md#release-and-docs-workflows).
- **A first visit from a fresh copy**. The quickstart was followed step by step up to a game that bots had
  tested. What got in the way is repaired. Pictures of maps under an open sky are bright. `atoll up` prints
  only what somebody has to know. **Parkour** comes first in **New game**. An unknown address in Studio
  shows a page that says so. A staff note stays with the report it was begun on.
- **Reviewed once more before publication**, area by area. About 150 mistakes were repaired, most with a test
  of their own. An independent second look at the repairs found eight new mistakes, which were repaired too.
  Not every file was read, and the review of storage and backups ended early.
- **What people would have noticed**. A finished round of Capture keeps its result when the scorer leaves.
  Undo and redo leave alone what somebody else built in between. A damaged region file no longer replaces
  saved terrain. One failed command no longer ends the supervision of a whole node. An appeal cannot get
  stuck between two decisions. Studio asks before unsaved work is lost, also when signing out.
- **What stays open** is written down where the feature is explained, for example for
  [support messages](architecture/support.md), [matches](architecture/game-host.md) and
  [appeals](architecture/appeals.md).

## Landed on 29 December

The changes below were developed between 26 and 29 December. A local macOS test run passed before publication.
Check CI separately on the public revision.

- **Studio for people who have never seen it**. Studio has seven places now: Home, Games, Servers, Players,
  Content, Maps and Settings. A page does one job and says it in plain words. Home names what needs somebody
  and leads there. What only a technician needs waits behind "Technical details". The pages reach 209
  operations, 134 before, and the developer console still has all of them.
- **One button from a change to the players**. **Update for players** saves a changed game, lets bots test
  it, publishes it and opens it. If one step fails, it stops there and says why. Two clicks or two tabs share
  one test. [Make a game in Studio](guide/make-a-game.md#in-studio).
- **Editors instead of forms**. Items, NPCs and holograms have editors made for them, which save by themselves
  and bring back earlier versions. Places are picked on the map, sounds and pictures from the library.
  [Limits](#other-limits-and-follow-ups).
- **Players find the open games**. `/play` lists them and joins one by its name, `/lobby` and `/hub` lead
  back. Whoever reaches a lobby reads what is open. A lobby takes over new games and menus while it runs, so
  nobody there is moved. [Commands of a network](guide/release-notes.md).
- **Who can join**. A network is open to everybody, to people invited by name, or to its team. Somebody who
  may not join is turned away before they reach a server. The server list shows a network as closed while only
  its team may join. With an invitation list it shows the usual name, text and number of players. Name and
  picture in that list are one button now. [Who can join](guide/who-can-join.md).
  [Server list](guide/server-list.md).
- **Inviting friends**. The all-in-one service and container start on loopback. Save
  [who can join](guide/who-can-join.md) before opening TCP 25565 for the game and 8081 for packs with
  `--friends` or the [Compose override](guide/containers.md). To [close the network](guide/friends.md),
  restore loopback and remove port forwarding.
- **Helpers and passwords**. An invitation is one dialog with a role and a message to send. Its password works
  for a week and only to choose another one. Everybody can change their own password, an administrator can
  give a new one, and `atoll auth reset-password` replaces the owner's.
  [Invite helpers](guide/invite-helpers.md).
- **Backups in three steps**. Studio sets up encrypted backups, makes the recovery key in the browser and
  names failures on Home. [Backups](guide/backups.md). [Restore](guide/restore.md).
- **Moderation with one question**. A kick, a mute and a ban are one dialog each. A mute can cover every chat,
  and the player reads where, how long and why. Bans and mutes have a list with a way back. Messages, reports
  and appeals share one inbox. [Moderation](guide/moderation.md).
- **A landing page**. `cargo xtask site` builds a page with a moving block world, small demos to
  try, the measurements and a press kit. With `--publish` it checks the operator's details, adds the imprint
  and the privacy notice in English and German, and writes a zip file for any static host.
  [The landing page](development/site.md).
- **The guide as part of the page**. The same command turns the guide into 41 web pages with a start page
  and a search that runs in the browser. Without WebAssembly the pages still show the whole text.
- **30 new pages in the guide**, each about one job. [Contents](SUMMARY.md).
- **Example game**. The scaffolder creates a map, game code, assets and bots that exercise both a win and a
  loss. Bots played consecutive rounds. Visuals and audio still need a real client check. See the
  [example walkthrough](guide/ghost-house.md).
- **From a published game to its players**. `game.launch` opens a published game in an arena group of its
  own, with a waiting room and an address. It takes only a build, map and content that passed the bots on
  this version. Publishing further edits changes nothing for the players until the next launch, and an
  earlier release can be opened again. When Kraken withdraws a release, no new round starts through the
  lobby, and rounds in progress can finish. `game.get` shows the development server and the live one side by
  side. A development game that went to sleep is started again by the next player who joins its waiting room.
  Players who wait read what they are waiting for, in English or German, and keep the resource pack they have
  already loaded. [Let players in](guide/open-a-game.md).
- **A lobby on a map of its own**. A lobby can run a reviewed map with its lighting. `lobby.scaffold` prepares
  the map and a draft. The plan names the affected lobby groups. Players see the changes after publication.
  [Lead players to a game](guide/lobby.md).
- **Dark rooms in matches**. An arena can use the light of its map instead of full brightness, and lamps
  light up when the game changes a block. The game's author chooses it, and the bots test with the same
  setting. Such a map may cover 24 by 24 chunks. [Dynamic
  lighting](architecture/distros.md#dynamic-lighting).
- **More for games to work with**. A game can now play private sounds, show titles, boss bars and pictures,
  draw dust, move item models, change time and weather, lock slots, hold or push a player, decide who may
  hurt whom, keep somebody alive at the last hit and let them watch. It hears of clicks, hits, falls and item
  use. Each of these is a grant that the game's manifest has to ask for, with a limit for each tick. Older
  components run unchanged. [Give players something to
  do](guide/game-rules.md#give-players-something-to-do). [Limits of a match](architecture/game-host.md).
- **More room for servers on one machine**. `atoll up` measures the machine now: all processor threads and
  70% of the memory count for planning, at least enough for a lobby, two games and the replacement of one of
  them. Until now every machine had the same 2.3 GB, so a lobby could no longer be updated once two games ran
  beside it. `network.resources.set` and `node.resources.set` change the limits while the network runs. The
  first start reserves up to 32 ports instead of two. If no server fits, the message says what is full, how
  much is free and what helps. [More servers on one
  machine](guide/publish-content.md#more-servers-on-one-machine).
- **Repairs: what a player owns**. A player whose saved data cannot be read is refused at the login, and the
  file stays as it is. Until now they started anew, and the next save replaced their inventory. A player who
  comes back at once, for example after a change of server, finds what they left with. An item that was
  picked up no longer returns from a stored chunk. A checkpoint keeps the entities of a chunk that wakes up
  meanwhile, or it fails and says so. One damaged chunk no longer closes its whole region or the server. [A
  player file cannot be read](guide/troubleshooting.md#a-player-file-cannot-be-read).
  [Limits](#data-loss-and-recovery).
- **Repairs: rounds, queues and results**. Everybody keeps their place in the queue until the whole match has
  started. When the score is stored, the arena closes and its players go to a lobby. Until now everybody who
  had joined through the address of a mode queued for it again, and lost the connection when it was full. If
  a game stops in the middle of a match, its players are sent on. A result counts only for a round that the
  control plane started, once for each player, and it waits when the disk is full. An ordinary login no
  longer lands on the server of a round. [Results](architecture/game-host.md#delivery-and-durable-results).
- **Repairs: players who lost their connection**. Most of the players that a run under heavy load lost had
  read that access could not be verified, and none of them was banned. The proxy now keeps a player for up to
  20 seconds while it asks again; a known ban still ends the connection at once. A player whose server is
  gone and whose mode is full goes to a lobby. Fast clicking and walking no longer fills the queue of held
  packets. The log names every kick and every arrival that a server refused.
  [Troubleshooting](guide/troubleshooting.md).
- **Repairs: maps**. An imported void or flat world stays void or flat, a world without generator settings
  gets nothing around it, and new terrain grows no trees into a finished build. A match takes another variant
  of its map when one is damaged. A map that is too large for a match, or whose furniture is incomplete, is
  refused at its release instead of at the first match. The world of a stopped build session can be
  [recovered as a new map](guide/building.md).
- **Repairs: building rights**. A reviewed edit is bound to the exact blocks and displays it changes. An
  interrupted edit takes back only what it wrote itself. Placing furniture asks for the permission of that
  furniture and checks every cell against the protected regions. The review of a generated map lists only
  real changes. [Build edits](architecture/build-edits.md).
- **Repairs: releases**. A release now records which files of the asset library its pack uses. Until now an
  approved release could look different after somebody replaced a texture. A review request builds the pack
  and is refused, with the entry and the file, when something is missing. A node keeps the release it runs
  until the next one is complete. Somebody whose grant covers a part of the content no longer sees the files,
  packs and unreleased games of the whole network. A draft from before the update has to be submitted again.
  [Update Atoll](guide/upgrades.md).

## Landed on 26 December

- **Desktop load test and cost report (99)**. Earlier builds ran a lobby, a survival world and two arenas on
  four desktop threads with about 24 GB available. Two 30-minute runs with 100 bots lost two connections and
  zero respectively. The second kept 20 ticks per second on every server and used 0.91 CPU threads and 1.5 GiB
  of memory. A separate two-minute step with 200 bots recorded 1.06 threads and 1,666 MiB of summed resident
  memory. The steps reached 400 connected bots before the proxy limited the next step. Both VPS sizes and the
  price difference are projections. The minimum memory for Paper and Velocity was never measured.
  [Results](architecture/benchmarks.md#thirty-minutes). [Costs](architecture/costs.md).
  [Open tests](#other-limits-and-follow-ups).
- **Arrivals and slow disks**. The first long run of the benchmark lost two of 100 bots, and the search for
  the cause found two faults. A player who died in the moment of arriving on a server waited there for 30
  seconds and then lost the connection: the server took the arrival back, and the proxy held the respawn until
  the arrival was confirmed. A server now remembers the first loaded world, and the proxy passes the respawn
  on. The login limit no longer runs on while a seat waits for a busy control store. The second fault was
  worse: when the disk stood still for more than two seconds, all game servers of a host ended at once,
  because their monitors answer from the same thread that writes to disk. The monitors now answer at any time,
  and a server waits up to 30 seconds. Both have tests that failed before. That the first fault was the cause
  of the two losses is likely, not proven, because the log of that run was gone.
  [When the disk is blocked](guide/upgrades.md#when-the-disk-is-blocked).
- **Benchmarks (30)**. The [historical records](architecture/benchmarks.md#results) describe earlier builds on
  26 December. On four desktop threads, single servers used about 80 MiB before joins and 148 to 330 MiB with
  100 bots in short windows. One [comparison](architecture/performance.md#atoll-against-paper-and-velocity) on
  eight desktop threads with 100 bots recorded 7.0 CPU ms per player-second for Atoll and 15.2 for Paper.
  Atoll ran on normal difficulty, Paper on peaceful. Only Atoll's bots died and respawned. The driver could
  not decode 25.8 to 30.2 % of packets from Paper and Velocity. Java touched its whole heap at startup. Repeat
  the tests on the public revision before attributing these figures to it.
  [Limits](#other-limits-and-follow-ups).
- **Content changes without a restart (50)**. Publish a change to an item, a menu, a HUD, a sound, an
  NPC, a piece of furniture or a mob, and a running server takes it over between two ticks. Everybody stays
  where they are and keeps their inventory. Each player sees a new look as soon as their client has the new
  pack; a change without new files needs no download. A release whose pack cannot be built is refused, and
  the one before stays. What cannot change on a running world, such as a custom block or a scene, starts a
  new server, and the group and the Releases page say why. The way back to an older release works the same.
  An item whose definition was deleted stays as a placeholder and comes back with it. In the test two bots,
  one of them slow to load packs, stayed on their survival server through two changes, a refused release and
  the way back. Checked by tests only. The benchmark of the step misses its goal: with 100 animated
  figures and 50 bots the content work of a tick takes 11.5 ms (p95), and the goal is 5 ms. No tick was
  late. [What players see](guide/publish-content.md#what-players-see-during-a-live-update).
  [Measurement](architecture/benchmarks.md#100-figures).
  [Limits](#other-limits-and-follow-ups).
- **An erasure survives a restore (97, part)**. A backup repository keeps a sealed list of the erasures that
  came after its older generations. When such a generation is restored, Atoll repeats them in the database
  and in the worlds before a server starts or a player can join. Evidence of an open case stays with its
  reason and its review date. If the list is missing or damaged, the restore stops and says so;
  `--allow-missing-erasures` goes on without it. Backups no longer wait while a world is still to be cleaned,
  and they expire by the exact generations that hold the player. The hourly clean-up reads file contents only
  when it is about to delete something. Checked by tests, one of which kills the process in the middle of a
  repetition. [Restore](guide/upgrades.md#restore). [Limits](#data-loss-and-recovery).
- **Export and erasure reach every store (90)**. A register names each table, file and cache that can hold a
  player's data, with its purpose, its lifetime and the code that exports and erases it, and a test fails
  when somebody adds a store without an entry. `privacy.export` and `privacy.erase` now reach the worlds as
  well: saves, statistics and progress, the owners of furniture and entities that remember a player, also in
  checkpoints, and on other hosts whose folder an operator mounts for it. The plan of an erasure names what
  goes with the player, such as a staff account with its drafts, and a staff member confirms it. A world in
  use is cleaned when its server stops; until then that player cannot come back to the network. Support
  messages, staff notes, game results, webhook deliveries, finished jobs and queued console lines expire by
  themselves. A page in Studio shows these periods and the holds that delay an erasure, and can switch off
  the capture of private chat in all networks. Checked by tests only. [Privacy](architecture/privacy.md).
  [Limits](#access-and-privacy).
- **A distro for trying things out (28)**. `atoll up` offers a fifth template, `dev`: a server that hosts any
  content, a flat or a saved world, and games. It exists only in an environment named `dev` that is not
  marked as production; the control plane, the node and the server each refuse it anywhere else. Staff
  switch on [outlines](guide/dev-server.md#see-what-the-server-sees) for one player, who then sees what can
  be clicked, what is solid and where the regions of the map end, with a bar for tick time, entities,
  memory, release and game build. `dev.profile.start` measures up to a minute of ticks and names the slowest
  systems, without an open port. `game.reload` puts a newly pushed build in place for the next match, or for
  the running one after a confirmation; a build that fails its checks is refused and the old one stays. Its
  matches follow the same rules as on an arena server: players arrive in survival mode, and no monsters,
  weather or nights appear by themselves. An empty session ends after 30 minutes, or at once when the group is
  scaled to zero, and frees its place. In the test a bot was on a stopped session again 1.6 seconds after it
  was started. Checked by tests only. [Guide](guide/dev-server.md).
  [Limits](#other-limits-and-follow-ups).
- **Service secrets reach a game (97, part)**. A game names the secrets it needs, an administrator grants
  them with the deployment, and the server receives them through a pipe when it starts, never on a command
  line or in a file. The game reads one with `ctx.secret`; without a grant the answer is `Denied`. A secret
  belongs to one network, environment and service, and it is encrypted in the store. Replacing one in
  production and deleting one need a staff member's confirmation. `secret.list` shows which running
  servers still hold an old value, and the servers' logs mask exact values. `token.rotate` replaces the
  bearer of a node or an API client without a new registration. The
  [guide](guide/game-rules.md#give-a-game-a-service-secret) shows the whole way. Checked by tests only; no
  bundled game uses a secret. [Limits](#other-limits-and-follow-ups).
- **A way back after an upgrade that changes a world (97, part)**. When a new server version rewrites a
  world so that the old version cannot read it, the node keeps the world's last checkpoint from before.
  `group.rollout.rollback` stops the new server, puts that world back and starts the old version from it,
  after a staff member confirmed it: what happened since the upgrade is lost, and the plan says so. The
  same program is not started on that world again. If a server dies in its final save, its last sound
  checkpoint can be brought back the same way. An older Atoll opens the data folder again where every
  [store migration](guide/upgrades.md#store-versions-and-migrations) in between allows it, and refuses it
  otherwise. After a restore of the whole installation the servers that ran come back by themselves, the
  lobby first. In the test, a survival server was killed and its data deleted; 18 seconds after the
  restore began, a bot found its block, its chest, its inventory and its furniture again, and 3.8 seconds
  of play were missing. The systemd services now create a backup folder that they may write to; nobody
  has installed them on a host yet. Checked by tests only.
  [How to go back](guide/upgrades.md#go-back-after-a-world-upgrade).
  [Limits](#other-limits-and-follow-ups).
- **Backups that hold up (97, part)**. Two reviews had found ways to lose a backup and ways to get one
  that does not restore. A backup now lists its files after the database snapshot, and it is published
  only when every world has a finished checkpoint and every asset, map preview and key file that the
  database refers to is there. A repository has an identity: clean-up deletes only what Atoll wrote into
  the configured repository, a swapped or missing disk stops it, and a clock that was set back no longer
  lets it delete the newest generation. A damaged generation cannot push out a sound one, and a check of
  the newest backup names what is damaged before it falls back to an older one. A restored installation
  starts with its backups suspended, so that it cannot delete generations newer than itself, until an
  owner connects a repository again. The next restore cleans up after one that was interrupted. Changes
  that can delete backups need the confirmation of a staff member, and a role that is limited to one
  project cannot touch them. A server that pauses for an announced save is no longer taken for a hung
  one. `atoll` lists the recovery points of a repository without a running installation. Checked by tests
  only. [What is still open](#data-loss-and-recovery).
- **Insights (90, part)**. A page in Studio shows the players of a network by hour or day, an estimate of
  how many different people came each day, waits and abandoned tickets of managed queues, unresolved
  cases, and how long support takes to answer and to resolve. A second board for administrators and
  auditors counts repeat reports, outcomes of appeals, sanctions taken back, exceptions to chat filters,
  failed deliveries and economy adjustments. Both hold numbers only, no names, messages or case texts.
  `insights.activity`, `insights.oversight` and `insights.cases` give the same to the command line, REST
  and MCP, and staff can add the figures to a question for Tern. Counting starts when Atoll first runs
  with Insights or when a network is made; earlier events are not counted. After a crash, `atoll up`
  closes the sessions of the time before it lets anybody in, so nobody stays online by mistake. Checked
  by tests only. [How the counts are made](architecture/moderation-integrations.md#dashboards).
  [Limits](#other-limits-and-follow-ups).
- **Scenes (48)**. A Kraken entry `atoll.scene` holds a timeline of camera moves, performers with clips,
  sounds, particles, titles, a fade and events for the running game. `scene.play` shows it to one to four
  players on a server, each with a camera of their own, and `scene.stop` ends it. A player skips it with
  the sneak key if the scene allows that. A skip, a stop, a death, a disconnect, a move to another server
  and a new release all give back the camera, the performers, the sounds and the titles, and a HUD or a
  command that set a title meanwhile keeps it. The player's body stays in the world. The engine got ten
  patches for this, one of them for every player who moves: the count of who watches a chunk stays right
  when a view changes twice in a moment. There is no command in the game: both operations need the grants
  for the console and for player names, and they are planned, applied and audited like other changes.
  Checked by tests only, one of them with two bot players on a network started with `atoll up`. No real
  client has seen a scene yet. The [guide](guide/publish-content.md#publish-a-scene) has an example to
  copy. [Limits](#other-limits-and-follow-ups).
- **Backups of a running world (97, part)**. A running server now writes a
  [checkpoint](guide/upgrades.md#how-current-a-world-in-a-backup-is) of each persistent world every 15
  minutes, furniture and mobs included. Before, a backup held a world as of the last shutdown of its
  server. A backup takes each world from one finished checkpoint, also when the server writes a newer one
  meanwhile. Retention and the expiry after a privacy erasure run on their own schedule, also while
  backups fail or are switched off. A full repository makes room where that helps, one damaged manifest no
  longer stops the other generations, and a clock that was ahead once no longer stops the schedule.
  `backup.configure` lists what a new retention deletes and then needs the production approval. Checked by
  tests only: a block that was placed on a running server stood in the restored backup although the
  server's process had been killed. Two reviews found further faults, most of them older than this work;
  the entry above says what was fixed.
- **Furniture that players place, sit on, turn and take back (38)**. A furniture kind from Kraken
  (`atoll.furniture`: an item, a model, solid boxes, clickable boxes, seats and a rule for turning)
  can now be placed in the world of a server with writable terrain. A player places a piece with the
  kind's item, sits down by using it, turns it by sneaking and using it with an empty hand, and takes
  it back by hitting it. A piece is solid and belongs to the player who placed it, and a use can also
  open a menu or run another [menu action](guide/menu-actions.md). Every change is written in steps
  that can stop halfway: after a crash there is the piece or the item, never both and never neither.
  For that the engine now writes a player's file beside the old one and renames it. Staff list the
  pieces of a running server with `furniture.list` and remove one piece or a whole kind with
  `furniture.remove`. A removal is final, so an owner confirms it, and a token can only plan it.
  Build worlds place the same pieces into a map, and matches show them as scenery.
  Checked on a fresh network started with `atoll up`, with two bot players on a survival server: a
  stool, a post and a sign were published and placed. One player sat down and stood up. The second
  read "This seat is taken." and "This belongs to another player." and was stopped at the edge of
  both pieces. The post, placed at 45 degrees, filled one column of blocks, and the sign opened its
  menu. The owner turned the stool and the sign by sneaking and using them with an empty hand, and
  the second player was refused. All pieces, turned ones too, stood again after `instance.stop` and
  after a second release. A stool that was placed 0.35 seconds before the server's process was
  killed stood after the restart, and its item was gone. A removal by staff kept the piece while the
  owner's inventory was full and returned the item once there was room. An API token listed the
  pieces and planned a removal, and its apply was refused. The
  [furniture page](architecture/furniture.md) has the order of the steps and the
  [guide for test bots](guide/test-bots.md) the commands of this check.
  [Limits](#other-limits-and-follow-ups).
- **Games from a template or from your own code (94)**. The Games page of Studio, the `game.*`
  operations and the `atoll game` commands make a game, test it with bots and put it on a
  development server. A template (Capture, Ring or Parkour) and a few values write the Kraken
  entries and a generated map into a draft. `atoll game new` writes the Rust starter code, SDK, WIT bindings
  and both license texts. Choose MIT or Apache-2.0 for the supplied code. `atoll game build`, `check` and
  `push` compile it, run the bot suite locally and upload the component. `game.test` runs the game in a child
  process with limits for time, memory and output and reports five levels: definition, build, startup,
  playability and release. `game.deploy` starts a server in the game's own group in the development environment,
  `game.rollback` returns to the build before, and `game.publish` releases the draft and refuses a
  game whose last test failed. A token or an agent can plan these changes; a member of staff has to
  confirm or apply them, and the same now holds for `template.publish` with a game component.
  Checked on a fresh network started with `atoll up`: a Capture game was scaffolded and passed its
  test in 6 seconds. A project from `atoll game new` was built in 10 seconds, checked, pushed, tested
  and deployed, and its server was ready 6 seconds later. Two bot players joined through a queue
  room, one walked onto the hill, and both read "red wins". A second deployment started beside the
  first, and a rollback returned to the first. A game whose hill is out of reach failed at
  playability and could not be published. A Ring game was made, tested and deployed in the browser
  alone. A fault found on the way is fixed: an arena map with more than 100 objects never reached
  its server. The [guide](guide/open-a-game.md#on-the-command-line) has the commands and the
  [game host page](architecture/game-host.md) the limits of a test.
  [Limits](#other-limits-and-follow-ups).
- **Tern drafts mobs, checks drafts and can be cancelled (96)**. In the Draft mode of
  [Tern](architecture/ai.md#tern-the-studio-assistant) the kind Mob asks for a released rigged model
  and, if wanted, for the items the mob may drop. An answer of the model is checked with the rules of
  `kraken.draft.add` before anything is planned, and a refused answer goes back to the model with the
  field that was wrong. The new Verify mode builds the resource pack of a draft as a test and runs
  the checks of a review request. It asks no model, costs nothing and changes nothing. While a
  request runs, Studio shows its step and a Cancel button, and a cancelled request stages nothing.
  Checked in a browser on a network started with `atoll up`, against a scripted local endpoint: with
  two rigs and none chosen the request was refused before the endpoint was asked; a mob on a chosen
  rig was drafted, staged and verified without a finding; a second mob with a bone that the rig lacks
  got one finding at `/hitboxes/0/bone`; a request that waited for the endpoint was cancelled. An
  answer with an unknown field was refused and its correction accepted. The first mob was published,
  reached a lobby after 9 seconds, was spawned with `mob.spawn` and seen by a bot player. The
  endpoint received the key of the chosen rig and nothing else of it, and no account, network or
  file name. No test used a real provider or a real key.
  [Limits](#other-limits-and-follow-ups).

## Landed on 25 December

- **Live support (87)**. A player writes `/support <message>` in the game, and staff answer on the
  [Support page](guide/support.md) in Studio or over the API. A supporter claims a conversation, and
  only its owner answers. Moderators and admins read, assign and escalate; they do not answer and see
  no staff notes. An answer reaches the player at once, or in order at the next visit, and a line
  points to `/support` when an answer may have been missed. Staff notes never reach a player. API
  tokens, MCP clients and Tern get the states without the message text. For 14 days a player's next
  message opens an ended conversation again. Muted players can write. A player is limited to 512
  characters, one message in 3 seconds, 20 in 10 minutes and 30 in a row without an answer.
  Conversations are part of privacy export and erasure, and they are deleted 180 days after their end
  or after 180 days without a change. Checked on a running test network with a bot player, three staff
  accounts, an API token and a browser: the message of a muted player arrived; a moderator could read
  it and was refused the answer, the claim and the notes; the second supporter was refused with the
  owner's account; an answer typed in Studio appeared in the game in the same second; two answers
  given while the player was away arrived in order at the next join; and no note text reached the
  player. [Limits](#other-limits-and-follow-ups).
- **Model and mob editor (73)**. The Models page takes a Blockbench project, shows its bones and plays
  its clips, and saves it to the asset library. For a published mob it draws the hitboxes on the rig
  in the pose of the timeline, lists them in numbers, and shows what the entry tells the server to do:
  health, speed, damage, goals in their order, drops and spawn rules. "Preview in game" spawns the mob
  on a running server and removes it again, each as a plan that names mob, place, release and server
  before it is confirmed. A rig that takes its textures from the asset library is drawn with them.
  With reduced motion a clip moves one step per press. `cargo xtask wasm-traces` runs the pose sampler
  as WASM and compares it with native code; both recorded traces give the same digest. Checked in a
  browser on a running test network: a bot player saw the mob appear at the chosen place with its two
  hitboxes and disappear again. [Limits](#other-limits-and-follow-ups).
- **Content editor (72)**. In Studio an item, a block or a piece of furniture is edited in a
  [form with checks next to each field](development/content-editors.md) and a 3D preview, drawn by the
  model crate that the server uses. The preview also reads a block or item model in the game's own JSON
  format (its elements, or one of eight full-cube parents), shows each appearance of a block with its
  rotation, and opens with the front on the right, like the game's inventory. "The preview as text"
  lists size, parts, textures and problems for people who do not see the picture. "Give it to a player"
  hands the published item to a player who is online, with the rights of the signed-in person, and
  waits for the server's answer. A texture that the asset library does not have is named as what stops
  the pack, and when a group cannot run the release, the form shows that group's reason from the host.
  Checked in a browser on a running test network: a block with two appearances, a block with a missing
  texture, and an item given to a bot player, who got one stack for two presses of the button.
  [Limits](#other-limits-and-follow-ups).
- **A server takes players while its first one arrives or its last one leaves (86)**. Routing treated
  a server as offline from that change until its next heartbeat, so a join, a move or a staff member
  who started to spectate could be refused in that moment. The last sample that found the server ready
  now stays valid across the change, for 30 seconds at most, as before. The test with a spectating
  staff member failed in four to five of ten runs alone on a developer machine and passed in 15 of 15
  with the change.
- **A restored installation starts when its node was ahead of the database (97)**. A backup copies the
  database first and reads the node's files after it. A server that changed its phase in between left
  the node ahead of the control plane, and the restored node refused every start with "inconsistent
  assignment, identity or resource reservation". `atoll restore` now leaves the node's cursor out and
  marks the folder; on its first start the node matches its records of servers with the control plane
  once, before it starts anything. Worlds and other files in a server's `data` folder are not touched.
  Backups that exist already restore the same way. On a developer machine the restore drill failed in
  ten of ten runs alone before the change and passed in 15 of 15 after it. On a running test network
  with two groups and a published NPC, a restore 87 seconds after the backup started in 8 seconds, and
  a bot joined and saw the NPC and the hologram of the restored release.
  [What stays to do by hand](#data-loss-and-recovery).
- **NPCs, holograms and dialogues (49)**. A release places non-player characters with a skin from its
  own pack and floating text in lobbies and match maps. A click opens a dialogue on the client's own
  dialog screen, in the player's language; a reply can lead on, open a menu, send a game event, move
  the player or run an operation that the network approved. A game may show and remove such figures
  in its own match. On a running network two bots, one with English and one with German, saw the NPC
  with its skin and the hologram in their own language and read the dialogue in it. A reply that
  scales a server group answered "This action is not enabled on this network." before the approval
  and "Done." after it, and the server started. That closes step 49. A person with a stock client has
  not looked at an NPC yet. [Limits](#other-limits-and-follow-ups).
- **A player who is still arriving, and a player who reconnects at once (60)**. `menu.open`,
  `menu.close`, `hud.show` and `hud.clear` answer a conflict with `reason: "arriving"` in its details
  while the player's client still loads the world. Nothing is queued then, and the caller plans again a
  moment later. Before, the answer was "not on this instance" although `player.directory` already
  listed the player there. A login now waits for the previous session of the same account to end: a
  quarter of the login limit, at most three seconds. Before, it was refused at once with "Access
  denied". One account never has two sessions, and a new login never replaces a live one. Two tests
  that failed in CI showed both; CI now reports every failing test program of a push. On a running
  network `hud.show` answered "arriving" for the six seconds that a slow bot took to load the world
  and `queued` after that, and five rounds of leaving and joining again at once all joined.
  [Limits](#other-limits-and-follow-ups).
- **Chat filtering (83)**. The proxy ignores the Microsoft account filter setting. A new network has no filter
  rules, and proxy chat has no signed evidence for vanilla reports.
  [Set network rules](guide/moderation.md#before-you-invite-players) and tell players to use
  `/report <player> <reason>`. Three bots checked the network filter on a server started with `atoll up`.
  One that asks for filtered text and one that does not read the same lines.
  With a `mask` rule for a word on the default filter, both got `***` for a message with that word, and
  the message as written once the rule was removed. A bot with chat hidden got no player chat until it
  switched chat on again. `atoll-bots` has `--text-filtering` and `--chat-mode` for such checks. A
  person with a stock client then wrote on such a network in online mode: the messages read as
  written, and one with a masked word came back as `***`.
- **Discord and webhooks (88)**. A player types `/link discord` in the game, gets a
  code and enters it in the `/link` command of the network's own Discord application. Discord signs
  that command, and Atoll links the accounts only after it has
  [checked the signature](architecture/moderation-integrations.md#linking-a-minecraft-player-to-discord).
  No grant and no token confirms a link any more, and the operations `discord.link.request`,
  `discord.link.confirm` and `discord.link.remove` are gone. Attempts are limited per account, per
  source and per network. An admin sets it up in Studio under Integrations, see the
  [guide](guide/discord.md#account-linking). The
  [update removes the links](guide/upgrades.md#before-the-upgrade-discord-links-are-dropped) that an
  earlier version stored. Checked on a running network with a signing key of its own: a signed command
  linked a character, a wrong and a used code got the same refusal after the same quarter second, a
  second character could not take a linked account, the player and staff each removed a link, and
  commands with an old timestamp, another key or no signature were refused. The same check saw the
  notifications: a case opened by `/report` reached a receiver in the Discord format and in Atoll's
  own, signed and without a player's name or text, and a receiver that answers errors was tried eight
  times and then listed as failed under Integrations. That closes step 88.
  [Not tried with Discord itself](#access-and-privacy).
- **A release moves a player once, and a pack is downloaded once (60)**. A player on a lobby that a
  release replaces now moves to a lobby that already runs the release. Before, the first move could
  go to a lobby that was replaced next. A pack keeps its ID on every connection, so a client that has
  it does not fetch it again at the next join. `hud.show`, `hud.clear`, `menu.open` and `menu.close`
  answer `queued` and refuse a player who is not on that server. When the proxy ends a connection, the
  player reads a reason and the log names the cause. A second move
  [is still possible](architecture/content-delivery.md#failure-and-recovery) when the new lobbies are
  full or refuse the player, in a short gap between two reports, after a crash, or when an operator
  drains a new lobby. Tests cover it with bots that answer a pack as slowly as a client. On a running
  network with two lobbies, two such bots went through two releases: each moved once per release,
  stayed connected, fetched each pack once and fetched nothing at the next join. A person with a
  stock client has not repeated a release yet.
- **The audit duty reads the content history**. `kraken.history.audit` needs the grant `cms.audit`
  alone, and the role `duty.audit` holds it. The history shows who did what and when, with digests,
  and no entry text.
- **CI toolchain**. The workflows pin Rust 1.100.1 so Clippy checks use the same toolchain across jobs. See
  the [CI page](development/ci.md#rust-version).

## Landed on 24 December

- **Published content reaches the proxy (63, 64, 65)**. The proxy of a network started with `atoll up`
  follows the content releases of its environment, as the lobby does. On such a network a `MOTD` entry
  was published, and two seconds later the server list showed its two lines with the number of players
  filled in, without a restart; `kraken.consumer.list` named the proxy with the new release as active.
  `atoll up` installs every built-in content type at each start, 20 at the moment, and
  `kraken.schema.install_builtins` had nothing to add. The owner read the last five rows of
  `kraken.history.audit` in a network session. That operation needs the grant `cms.audit`, which owners,
  admins and since 25 December the audit duty hold, and which no token, agent or linked in-game
  character can get. Also new, covered by
  tests and not looked at on a running network: a `Server list` entry and a restore in the server list,
  an environment that takes content as soon as `environment.create` has made it,
  `kraken.environment.list` and `kraken.environment.configure`, and a guarded rollout that ends by itself
  when nobody decides about it.
- **Fonts and HUD (39)**. A person with a stock Java client saw a published HUD on the action bar, the
  boss bar, the title and the sidebar, each line with its icon from a bitmap font. Nothing overlapped
  or was cut off at the GUI scales 1, 2, 3, 4 and Auto (24 December), and the texts were German a few
  seconds after the client's language changed (23 December). That was the check the step still needed.
- **The bundled lobby has a floor**. Players start on a stone platform of 9 by 9 blocks, and a player
  who walks off it is put back without damage. A person saw both with a stock Java client on
  23 December. A player who lands on ground more than 32 blocks below the spawn is also brought back,
  and a lobby that an operator deploys cannot have a map yet.

## Landed on 23 December

- **Custom mobs (46)**. A [custom mob](architecture/mobs.md) is one definition in a release: an
  animated model from a `.bbmodel` upload, health and damage, goals, drops and spawn rules
  ([guide](guide/publish-content.md#publish-a-custom-mob)). A server installs the mobs of its release
  before it accepts players. On a network started with `atoll up`, with a bot as the player: a model
  and its texture were uploaded, a rig, an item and a mob were published, `mob.spawn` placed the mob
  in front of the player, two hits killed it, the player picked up the drop under the item's name,
  and `mob.clear` removed a second mob after its plan was confirmed. Goals, spawn rules and the
  saving of mobs are covered by tests, goals and rules with protocol bots; on a running network they
  have not been looked at yet, and no stock client has drawn a mob. A group that is pinned to a
  release does not get the mobs of a later one, the count of live mobs in the instance report lags
  by one heartbeat, and the bundled lobby has natural spawning off, so spawn rules place nothing
  there.
- **AI moderation assist (89)**. It is optional and off until someone turns it on. A moderator asks for a
  [triage](architecture/moderation-integrations.md#ai-moderation-assist) of one case. It runs as a
  background job against the provider that Tern uses, and its answer is advice only: a score, labels, a
  short summary and its sources. It never sanctions, replies or changes a case. Names are replaced by
  placeholders before anything is sent. Reading a result needs `moderation.read`, and a result that was
  made from preserved chat needs `moderation.evidence` as well. On a network started with `atoll up`,
  with two bots and a scripted local endpoint: a report became a case, the triage came back with one
  advisory note, the endpoint had received "Player A" and neither player's name, and the review was
  recorded. An unusable answer failed that case only. A provider error paused the assist for the
  network until it was turned on again. The role with only the evidence duty was refused with a text
  that says why. After a hard stop in the middle of a request nothing stayed reserved and nothing was
  sent twice. A result that is withheld for lack of the evidence grant is covered by tests only: every
  built-in role that reads cases holds that grant. No test used a real provider or a real key.
- **Build in the game (76)**. A builder links a character to their staff account, opens a map as a build
  world with `/build open` and changes many blocks at once: a selection by wand or corners, fill and
  replace with lists of blocks to write and to change, outline, hollow and clear, balls and columns at
  the block they look at, copy, cut and paste with turns and mirrors, schematics from the asset library,
  undo and redo, and a save that becomes the map's newest revision
  ([guide](guide/building.md)). The same edits are operations (`build.*`) for the
  command line, REST and agents. On a network started with `atoll up`, a bot linked, opened a map,
  filled, undid, repeated and saved. The map could not be archived while the bot was inside. A backup
  taken with the bot inside passed its check. After a clean restart the saved fill was there; after a
  hard stop the saved fill was there and an unsaved one was not. Replace, outline, hollow, the shapes,
  copy and paste and schematics are covered by tests and were not tried there. There is no Studio page
  for it yet.
- **Tern, second part (96)**. Admins and owners set the provider up on the
  [Tern settings](architecture/ai.md#the-provider-form-in-studio) page and test the connection there. A
  saved key never moves to another address. Only an owner of the whole installation can save a loopback
  or private address, and every local model has one; a local provider that was saved earlier must be
  [saved again](guide/upgrades.md) after the update. An item may now have no model of its own and
  then looks like its material. On a network started with `atoll up`, against a scripted local endpoint,
  Tern answered a question, proposed one change that was applied after its review, and drafted an item
  that opened in the item editor. Studio offers the Item and the Menu kind. A menu draft is refused
  before any model is asked while the menu schema is missing, the content explorer has a button that
  installs it, and the staged menu opens in the entry editor. Mob drafts were not built then; they
  landed on 26 December. No test used a real provider or a real key.
- **Discord links and webhook addresses (88 part)**. The supporter and moderator roles lost the grant
  to confirm a Discord link. Since 25 December
  [no grant confirms one](architecture/moderation-integrations.md#linking-a-minecraft-player-to-discord).
  Every [webhook address is sealed](architecture/webhooks.md#the-address-is-a-secret)
  and shown as scheme and host only, and `webhook.update` keeps what it leaves out. Both changes need a
  step [before the upgrade](guide/upgrades.md).
- **Test bots**. `atoll-bots` puts players on a network started with `atoll up --offline-dev` and
  steers them [from a file](guide/test-bots.md): they chat, walk, use items and run commands. The staff
  console was checked with it, without a Java client.
- **Published content reaches servers (35 to 40, 63, 65)**. A server group can
  [follow a Kraken environment](architecture/content-delivery.md), and the bundled lobby of `atoll up`
  follows `dev`. Publishing builds the pack, the node fetches and verifies the release, and the lobby is
  replaced by a rolling deployment; the [guide](guide/publish-content.md) has the steps. On a network
  started with `atoll up`, an item and a menu that Tern had drafted were published: about eight seconds
  later a new lobby ran each release, the proxy offered the pack and moved the bot players over,
  `item.deliver` put the item into a player's inventory and `menu.open` showed the menu with the item as
  its icon. A replaced lobby starts every player with an empty inventory.
  [What is still missing](#not-usable-yet-on-a-real-installation) is listed below.
- **Distro profiles and more local servers (23 to 27, 54)**. A node applies the distro profile that a
  template names. In the bundled lobby two bot players stood for four and a half minutes, saw no mob and
  took no damage. `atoll up --game-ports` and `node.ports.set` widen the ports for game servers. After
  `node.ports.set` on a running network a second lobby started, and a release replaced both lobbies in
  thirty seconds. A third lobby was refused with "Placement blocked" on the capacity of the bundled
  node. The `--game-ports` flag was not tried on a running network.
- **Item behaviors (36)**. Use, hit, eating and equipping of a custom item obey its permission and
  cooldown, also on a right click on an entity and when the item places a block. An accepted use
  performs the ordinary use of the item it is built on. The
  [behavior matrix](architecture/items.md#behavior-matrix) names the test for each case. On a network
  started with `atoll up`, a published item opened its menu on use, was refused while its cooldown ran
  and opened it again afterwards; a second item with a permission node did nothing for a player without
  it.
- **Sounds (47)**. Upload an OGG file, publish it as an `atoll.sound` and place it with an
  `atoll.sound_emitter` on a template or a map: everywhere, in a region or biome, or at a point
  ([document](development/sounds.md)). A server plays it to each player once the pack is applied. On a
  network started with `atoll up`, a bot player that accepted the pack heard a published sound every two
  seconds, also after the next release replaced the lobby.
- **Hitboxes (45)**. An actor carries up to 64 [hitboxes](architecture/actor-runtime.md#hitboxes) that
  follow its bones. A click only selects the actor: the server itself checks the player's view ray
  against the exact boxes, the reach and an optional permission. Protocol bots cover it. Custom mobs
  (46) use them.
- **Bulk edits (76)**. The [editing library](architecture/build-edits.md) provides a journal, undo and
  schematics for build worlds.
- **Sign-in and clearer answers on the command line (10, 13, 95)**. `atoll auth login` signs in at a
  hidden prompt or with a piped password and keeps the session for later commands
  ([quickstart](guide/quickstart.md)); `atoll auth status` and `atoll auth logout` show and end it. A
  refusal names the missing or misspelled field and shows the form of a valid input, a change that
  needs confirmation says how to confirm it, and `atoll ops list` says how many operations need a
  network scope. `plan.list` shows the plans that wait for a confirmation. Plain HTTP requests to the
  local host no longer pass through a configured proxy. On a host started with `atoll up`, sign-in,
  status and sign-out worked, each of the three hints appeared, a stand-in proxy received no
  connection, a plan was confirmed with `--approve-plan`, and a sign-in was refused while other users
  could write the session folder.
- **Moderation follow-ups (83, 90 part)**. `privacy.erase` reaches the chat history of every proxy and
  the staff chat stream ([privacy](architecture/privacy.md#durability-and-erasure)), and
  `moderation.case.reassign` gives an unresolved case to
  [another moderator](architecture/cases.md#cases-of-someone-who-left) or releases it. On a running
  network with two bot players, the lines of an erased player left the staff chat stream within a
  second and the other player's lines stayed; a claimed case was released, and its timeline names who
  moved it.
- **Menus that reach the whole network (40)**. A menu slot shows how many players are online in the
  network or in a group, [moves a player to another group](guide/menu-actions.md), gives a kit with a
  waiting time and runs an Atoll operation that staff
  [approved](architecture/hud-menu-runtime.md#operations) with fixed values and limits. A release
  gives itself no rights: an operation in a menu does nothing until a person approves it. On a
  network started with `atoll up`, with two bot players: a slot read "1 online" and changed to
  "2 online" a second after the other player joined; a click put the kit's items into the inventory,
  and the next click named the waiting time; a move to a group without a server was refused with its
  reason; a click on an approved `group.scale` started a server of that group, the same click right
  after it was told to wait, and the next click moved the player to the new server. The audit log
  holds the run under the menu's own actor and names no player. Step 40 is done; its limits are
  listed [below](#other-limits-and-follow-ups).

## Landed on 22 December

These features pass automated tests with protocol bots or a local host. Nobody has checked them with
an unmodified Java client, and several do not reach a network started with `atoll up` yet; see
[what does not work on a real installation](#not-usable-yet-on-a-real-installation).

- **Moderation team (82, 84, 85)**. Give an account the built-in `moderator` role and it can act at
  once: open a [case](architecture/cases.md#staff-open-a-case) about a player, sanction against it and
  reverse a colleague's decision. Whoever took part in a decision cannot reverse it. Owners and admins
  narrow or widen each moderator in the [staff directory](architecture/cases.md#staff-directory), in
  Studio or with operations. The [guide](guide/moderation.md) lists the steps. Permanent sanctions
  still need the owner role, and appeals can only be filed in the game.
- **File uploads (35, 37, 72, 73, 75)**. [Upload](guide/assets.md) textures, models, Blockbench
  projects, sounds and font sheets into the network's asset library from Studio, the command line or an
  agent. The host checks each file and names what is wrong with it. A ZIP of a Java world becomes a map
  in the catalog. A file cannot be removed from the library yet. A world whose regions are stored in
  the engine's own format is refused.
- **Custom items in the engine (35 part B, 36 part)**. A server that runs a release gives players
  [custom items](architecture/items.md) with their name, model and components. Permissions and cooldowns
  apply to use, hit, eat and equip. Items keep their identity and wear across restarts, chests and
  releases, and creative clients cannot forge them. `item.deliver` hands one to an online player.
  A player without the pack sees the packed item instead of a plain replacement.
- **HUD and menus (39 part B, 40 part)**. A server shows [HUDs](architecture/hud-menu-runtime.md) as
  action bar, boss bar, title, notice and sidebar in the player's language. A player without the pack
  gets the text without icons. [Menus](architecture/hud-menu-runtime.md#menus) have pages, open from an
  item or with `menu.open`, lead to other menus and can send an event to the running game. Nobody can
  take their icons. Since [23 December](#landed-on-23-december) a click can also move a player to
  another group, run an approved operation and give a kit.
- **Content editors in Studio (72 part, 73 part)**. Items, blocks and furniture have
  [forms with checks next to each field](development/content-editors.md) and a 3D preview. The Models
  page shows the bones of a Blockbench project and plays its animations. A rig can be spawned on a
  development server from there. Both steps were finished on
  [25 December](#landed-on-25-december), and placed furniture followed on
  [26 December](#landed-on-26-december).
- **Tern, first part (96)**. [Tern](architecture/ai.md#tern-the-studio-assistant) answers questions,
  drafts an item, mob or menu, or proposes one change, using a provider with your own key or a local
  model. It acts with the rights of the signed-in user, and nothing applies before that user confirms
  the plan. Token and cost limits stop it. The built-in builder, developer, admin and owner roles may
  use it; admins and owners configure it. The document lists
  [what is not built](architecture/ai.md#not-built-yet).
- **Discord notifications and AI moderation assist (88 part, 89 part, 90 part)**. A
  [webhook destination](architecture/moderation-integrations.md) can post new and escalated cases and
  appeals to Discord without names or texts. The optional assist scores and summarizes a case for staff
  and never sanctions. Studio has number-only boards for support and players. Linking a Discord account
  was not usable then, and live support conversations did not exist; they landed on 25 December.
- **Game SDK (92)**. A game is one Rust type with lifecycle methods, built on the
  [SDK](../crates/atoll-game-sdk/README.md) with teams, kits, objectives, cooldowns, statistics and
  results. A two-team example plays a full round in the tests.
- **Backups and service secrets (97, part)**. [Encrypted backups](guide/upgrades.md) run on a schedule
  into a local repository, with retention and a separate recovery key. `atoll restore` rebuilds an
  installation in an empty folder. An automated drill destroys and restores one. The step is not
  finished: read [the open gaps](#data-loss-and-recovery) before you rely on a backup of a world.
- **Release checks and large servers (15, 98)**. The release workflow no longer fails because of the
  informational systemd security score. A server lock is no longer inherited by unrelated processes.
  Server executables may have up to [2 GiB](architecture/operations.md#runtime-artifact-limit).
- **Live staff console (86)**. Studio lists who is online on a network and follows public chat, and
  both pages update by themselves. Staff link their own Minecraft character with a code and
  `/link confirm`, then spectate a player or teleport next to them as a hidden spectator. The
  character returns to where it stood when they stop or when the player leaves. The
  [document](architecture/staff-console.md) has the steps and the limits. All of this was seen on a
  network started with `atoll up`, with protocol bots as players. Nobody on the death screen is
  observed.
- **Example games (93)**. Capture with two teams, an elimination ring and a lobby parkour with best
  times are built only on the [SDK](../crates/atoll-game-sdk/README.md). The control plane
  [keeps finished rounds](architecture/game-host.md#delivery-and-durable-results), so a best time
  survives a restart of the arena, and `game.results.list` and `game.results.best` read them. Bots play
  all three in the tests, one of them through a queue and the proxy. No operation brings a game build
  to a real installation yet; see [below](#not-usable-yet-on-a-real-installation).
- **Engine patches (45, 76)**. The engine reports attacks on hitboxes and loads the entities of a
  chunk that a host holds; see the [patch list](../vendor/PATCHES.md). Hitboxes and the edit core use
  them since 23 December. A saved item display keeps its item.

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
- **Multi-node scheduling (59)**.
  [Placement policies](architecture/autoscaling.md#placement-across-existing-hosts) check inventory freshness,
  host labels, architecture, link and disk thresholds and failure domains. Starts reserve peak CPU and memory.
  A disconnected host retains its reservations. Writable worlds remain pinned to their original host until a
  separate fenced recovery. These scheduler checks do not establish remote deployment. Use the local node for
  playable servers.
- **Reports and cases (84)**. `/report <player> <reason>` and the
  `moderation.case.*` operations open [cases](architecture/cases.md) with a
  timeline, comments and a resolution. Two staff members claiming at once
  leave exactly one owner. A report freezes the chat evidence it refers to.
  Evidence is erased after its retention period and the case after the audit
  period; open cases and holds defer both.
- **Appeals (85)**. A sanctioned player appeals their own sanction with
  `/appeal`, which works while muted or confined. A banned player would need
  a linked web session, which no installation can create yet. The appeal reopens the sanction's [case](architecture/appeals.md).
  The staff members who issued the sanction can never claim or decide it.
  A reduction or lift is an ordinary sanction decision, so live sessions and
  logins follow it at once. Appeal texts follow the privacy registry.
- **Custom blocks in the engine (37)**. A managed server installs the
  blocks of its release after the engine starts. Players place them, other
  players see the substituted state and hear the place sound, and the blocks
  survive a restart. Without the pack a client sees the block's declared
  fallback. `block.allocations` lists each active appearance. Since 22 December
  a player can break a custom block and gets its drop and sound, placing
  respects spawn protection, and the step is marked done. Clients still mine
  at the speed of the vanilla block behind it, and custom light is not
  applied. See the [block runtime](architecture/block-runtime.md#known-limits).
- **Chat pipeline (83)**. Chat on a proxy runs through one
  [pipeline](architecture/chat.md): channels, filters, rate limits, delivery
  outcomes and evidence buffers. The proxy drops chat signatures and delivers
  unsigned chat. Since 22 December approved chat also
  [crosses proxies](architecture/chat.md#cross-proxy-relay): each proxy
  receives only what its own players may see, and a report there keeps the
  evidence. Chat commands such as `/me` pass the
  [same pipeline](architecture/chat.md#chat-that-backends-produce). Behind a
  proxy, players cannot use `/say` and `/teammsg`.

## Landed on 20 December

- **Distros (23, 24)**. The lobby uses immutable snapshots, shared chunk encoding and precomputed
  configuration. In the first [historical paired run](architecture/distros.md#published-map-results) with 50
  bots, the lobby used about 95% less CPU per join through the first batch and 52% less loaded resident memory
  than the earlier profile. The paired 200-bot test on that map did not finish.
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

"In progress" and "not started" follow the [roadmap](ROADMAP.md).

| Area | In progress | Not started |
|---|---|---|
| Release | 100 · [Source and release checks](launch-checklist.md). `cargo xtask dist` supports personal builds with local changes. Open game data reviews block `cargo xtask dist --release`. | none |

## Known issues and follow-ups

These limits surfaced during code review and tests on fresh installations. Check the affected workflow on the
version you plan to use.

- **Game data and builds (98)**. [Personal archives](guide/installation.md#build-an-archive-from-source)
  include Minecraft data outside Atoll’s license. Keep them private. Pumpkin does not verify the downloaded
  JAR or existing extraction against a pinned digest. A missing explicit JAR can trigger a download. See the
  [open checks](launch-checklist.md#before-publishing-binaries).

### Access and privacy

- **Who may change a network can learn whether a game exists there.** The dry run of `game.rollback` and an
  invented plan for `game.build.push` or `game.scaffold` answer differently when the game exists, also to
  somebody who may not read games. Other networks stay hidden.
- **A Discord link proves control of both accounts at one moment.** It does not prove that one person
  owns both, see [what is not proved](guide/discord.md#what-is-not-proved). Do not treat a link as
  proof of identity.
- **Discord linking was never tried with Discord itself (88).** That needs a real application and a
  public HTTPS address. The check on a running network signed its commands with a key of its own. The
  player is not told in the game when a link is made; `/link discord` shows it.
- **An erased player who came back before 23 December is not masked for the assist.** Since then a
  returning player is marked and the assist sends nothing about a case that names one. Players who
  came back earlier have no mark, and the store cannot tell who they are: their old names in open cases
  can still reach the model provider. Close such cases before you turn the assist on.
- **Passwords: what the review left open.** Failed sign-ins count for each name, whatever address they come
  from, so a stranger who guesses can keep somebody from signing in for a while. A helper who made a temporary
  password and then lost that right can still use the password until it ends, after seven days at most.
- **Staff characters are not protected from lower ranks.** Ranks are compared when a sanction hits a
  player character bound to a staff account, but no operation creates that binding. Any moderator can
  therefore sanction another staff member's character.
- **An erasure does not reach text that others wrote.** `privacy.erase` removes the player's own
  messages from the chat history of every proxy and from the staff chat stream. A message in which
  somebody else names the player stays until the buffer expires, after 15 minutes by default. For about
  a second after an erasure, an in-game `/report` can still store the player's messages in a case. A
  player who is online when they are erased stays connected.
- **Privacy: what the reviews left open (90).**
  - No player can ask for their own export or erasure: that needs a web session, which no route creates. Staff
    of the network do it for them.
  - A `/support` or `/report` that was sent in the same moment as the erasure can create a new record of the
    player. An observed player, reports about staff and the event stream keep some references.
  - A volume that does not answer holds up the clean-up of all networks. A survey of worlds that takes longer
    than an hour needs a new plan.
  - An export or erasure that was started before this update does not finish after it: start it again. Update
    servers and nodes together, because results from an older server can be dropped once an erasure expired.
  - The last result of a match can be lost when the disk fails at that moment, and a slow disk delays the
    other matches of the server. A console line whose file cannot be written is skipped for good.
  - A file name inside an uploaded map and chat text that spans several lines can reach an error message or a
    log unmasked. The names of an asset's file and its uploader stay in receipts longer than the period says.
  - Holds can be renewed for up to a year although the document says 30 days. A repeated request is not
    recorded again as a read of protected data.

### Data loss and recovery

- **A bucket can still be emptied into a custom block from afar.** A bucket is no longer emptied into the
  cell of a custom slab or tripwire block, by hand or by a dispenser. A player whose reach is raised above
  4.5 blocks still loses the content when the block is further away than that.
- **Backups: what the reviews left open (97).**
  - Start a new repository for this version and keep the old one for recovery. A generation from an earlier
    version cannot show its own damage without the key, an interrupted change-over of an old repository
    can hold up a recovery, and an older Atoll program that is started on a restored installation ignores
    that its backups are suspended. The [guide](guide/upgrades.md) says what to do.
  - A backup checks that the identity key and the service key exist and have the right length, not that
    they are the right ones.
  - After a move to another repository, nothing follows the deadlines of later privacy erasures on the old
    disk. Check that disk by hand.
  - After the disk reported an error for a folder, a later backup can rely on a file that a power cut then
    loses. Verify the repository after such an error.
  - A backup that was asked for by hand can run twice when the process is killed right after it finished.
  - A restore into another path of the repository's own folder, through a bind mount or through other
    capitals on a disk that ignores them, can write readable data into the repository.
  - Damaged or very large files of the repository's own lists are read whole and can use up the memory.
  - Leftover temporary files in a repository are neither counted nor removed.
- **A server that is killed while it saves can lose or double an item.** It writes the player's file first
  and the chest's region after it. An item that a player holds on the cursor is missing in a checkpoint.
- **What a restore does not bring back (97).** Logs of servers that had ended are not in the restored
  folder; the backup keeps them. A node on another host is not part of a backup and refuses a control
  plane that went back behind what it saw, and its worlds need a backup of their own. An installation that
  an earlier version restored and that does not start:
  [Troubleshooting](guide/troubleshooting.md#a-restored-installation-does-not-start).
- **Erasures and restores: what the reviews left open (97).** A node on another host that had not delivered a
  result yet can bring back an erased score after a restore. A player can get the same warning twice after
  one. The number of erasures that a start repeated is only in the log. The sealed list counts neither in the
  size of a repository nor in its limit, and thousands of erasures make logins slower. Unfinished uploads are
  not part of a backup: start them again.

### Found by the first stock client

On 23 December a person joined a network started with `atoll up` in online mode with an unmodified Java
client, for the first time. A script published a release with a font, six HUDs and a texture while they
played.

- **Chat arrived as `***` for many accounts (83).** A client that asks for filtered text got every
  message masked, its own included. Fixed on 25 December, see above: the same person then read their
  chat as written.
- **A release moved the player twice (60).** While the release reached the lobby, the player was moved
  first to a lobby without the pack and then to one with it. Fixed on 25 December for the usual case,
  see above: a bot that answers as slowly as a client was moved twice before and is moved once now.
  One second after the old lobby stopped, the client left and joined again. Neither log shows who
  ended that connection, the client's log names no disconnect, and the slow bots stayed connected, so
  the disconnect is not counted as a defect.
- **The pack was downloaded again at every join.** Each offer carried a new pack ID, so the client's
  own cache of server packs never matched. Fixed on 25 December: the ID stays the same.
- **`hud.show` answered success for a player who had left.** Fixed on 25 December: the operation
  answers `queued` and refuses a player who is not on that server.
- **Seen working:** the platform of the bundled lobby, the required pack, and the HUD on the action bar,
  boss bar, title and sidebar: with German texts a few seconds after a change of language, and on
  24 December at the GUI scales 1 to 4 and Auto.
- **Answered from the client's code, not seen on a screen:** chat with "Only Show Secure Chat" (83).
  The 26.4.1 client hides unsigned player chat with that option. Atoll sends disguised chat, for which
  the client [never reads the option](architecture/chat.md#secure-chat-across-switches).

### Not usable yet on a real installation

Checks on a fresh `atoll up` installation covered the CLI, REST and MCP. The workflows below still need
end-to-end verification or have known gaps.

- **Some published content still stops at the server (66).** Servers load none of a network's own
  schemas. Whether a game entry that refers to a mob still keeps its whole release off the servers
  has not been checked again since custom mobs landed.
  A kit reaches a player only through a [menu click](guide/menu-actions.md), and no server code hands
  out rewards.
- **Following a release has gaps (63, 65).** A group in an environment that needs staff approval cannot
  follow, and a game server is never part of a guarded rollout's canary. A group that an operator
  created follows only after `group.content.set`. With `--lobby-pack`, players of the lobby do not get
  the packs of published content. A replaced library file alone changes no pack; the release needs a
  content change.
- **Inventories do not survive a new server.** Most releases reach a running lobby now, see [which changes
  are live](architecture/content-delivery.md#which-changes-are-live). When a change needs a new server, an
  item that was delivered before is gone.
- **Remote nodes are experimental (15, 59).** A second machine can enroll and receive assignments. No
  operation publishes the server executable and configuration it needs, so assigned servers fail to start. Run
  games on the local node.
- **An imported world's way to a published map was not tried (26, 77).** An imported world brings
  terrain, and a map can now be [edited in the game](guide/building.md), but the whole way from an
  import to a published map release has not been tried on a running network.
- **Players have no web session (55, 84, 85).** Appeals and reports over the web and friends and
  parties outside the game need one, and no route creates it. In the game, `/appeal`, `/report` and the
  social commands work. Discord linking needs none since 25 December.
- **Some content types were installed and not tried (66).** `atoll up` installs every built-in content
  type at each start. A MOTD, a kit and a network settings entry were published on a running network;
  games, maps and rewards were not.

### Other limits and follow-ups

- Studio: menus, kits, rewards, models, placed sounds and texts still use a general form. An address that no
  page has answers with a message for programs instead of a page.
- Commands of the proxy: no unmodified client has seen `/play` and `/lobby` in its list of commands yet, only
  bots have.
- Friends: not tried are many idle connections at the port for resource packs on a Mac, which allows 256 open
  files, and a line on which a pack needs more than 20 seconds. The new network permission in the systemd unit
  was not tried on Linux.
- The example game's visuals, audio and worn models still need a real client check. Its text is English only.
  Use authenticated logins because the game recognizes returning players by name. Releasing a button or
  silently switching slots can go undetected. When the last human ghost leaves, the remaining players win.
- Live games and the lobby on a map: update the control plane, the proxies, the nodes and the servers
  together. A login takes one more answer from the control plane, and slow storage there holds up all logins,
  clicks and moves of a network, because they share one lock. When Kraken has withdrawn every earlier
  release, the automatic way back stops until somebody runs `game.launch`. A server that was pinned to a
  release on trial stays pinned when that release is withdrawn later. A replacement that was stopped before
  this version and has no stored verdict cannot be recognised. The length of a waiting line does not reserve
  a place for every member of a party. The first visit counts before its scene plays, so a player who leaves
  at that moment does not see it again. The map of a lobby needs complete Java chunks, at most 24 by 24 of
  them and 8 MiB. A menu entry with two approved gates to the same place is ambiguous. No command deletes a
  published map; archive it.
- Room for servers: the limits are reservations for planning and do not cap what a server really uses, unless
  the node manages a cgroup of its own. If another program takes a port at the last moment, the start is
  tried again on another port of the node, and a rollout can roll back because of it. Changing one of the
  four values by hand ends the automatic sizing of all four.
- Light in matches: a game that the bots tested with full brightness gets the light of its map on a
  development server. A border between chunks can keep old light when the neighbour was not loaded during the
  change. After a failed write the chunks concerned stay closed until the server restarts, which shows their
  last saved state.
- Games on one server share one lock: a slow game can delay the others there. A new build that fails to load
  on a development server can use up the working time of players who join at that moment. In stored results
  only the name tells a team from a player.
- Rounds and results: a result whose write hangs, instead of failing, is not saved at a shutdown. No test
  lets an arena die during the transfer or the start of a round, or restarts a real node in the middle of a
  game test. `game place` and `game start` on another match of a server leave no record while a queued match
  is prepared there, and results of such a round are then refused.
- Saves: entities above a chunk that cannot be read are lost when the server stops, and the checkpoint says
  so. An item that the server does not know is dropped when its owner joins. Mobs that belong to a structure
  can be missing when the server stopped in the middle of generating the chunk. A chunk that an earlier
  version saved half finished does not tell whether it only waits for light.
- Imported worlds: maps that were imported before 27 December keep their old surroundings. Import the world
  again to get the repairs; that makes a new map. Around an import without generator settings only the
  overworld is empty.
- Releases and files: `game.build.push`, `game.reload` and the check of a server program read whole files
  while they hold up other changes. During an update a node needs disk space for two copies of a release, and
  a node that cannot delete the folder `previous` takes no further release until somebody removes it.
  `pack.check` builds the pack also for a draft that changes nothing in it.
- Grants for a part of the content: before Atoll offers them, these must respect such a grant:
  `build.export`, the preview of an asset registration, the stored effects of a plan, repeated receipts of
  game deployments, downloads with `content.read` and the digests in the staff audit. Tern must refuse such a
  caller before it collects the context of a menu.
- Connections: while a player waits for a seat, the proxy keeps up to 400 of their packets and then stops
  reading until the seat is confirmed. The log line about a session that is still closing names the player
  and the UUID.
- **VPS acceptance remains open (99).** The desktop experiment used four groups, a local load generator and a
  placeholder Studio bundle. It simulated no replica or node failure.
  [CL-050](requirements/cloud.md#cl-050-single-host-fixture) still requires a rented VPS with at most four
  virtual CPUs and 8 GiB for €20 per month or less, ten groups, three 30-minute trials, external bots, full
  Studio, parties, packs, rollout and rollback, tick percentiles, a separate failure drill and saturation
  testing.
- **Idle memory (CL-047)**. With no game server, the later build used 255 MiB after five minutes, 1 MiB below
  target. The earlier build used 230 MiB in the same evening comparison. Other work ran on the machine. The
  cause of the 25 MiB difference is unknown.
- Benchmarks (30): short windows on one desktop computer. Repeated runs of 30 minutes for each distro
  (RT-041) and a comparison with the unmodified engine (RT-042) are missing. The proxy accepts 512
  connections by default, and `atoll up` has no option for more, so 88 of 600 bots were refused. About half
  of the others stayed in the waiting room, where players enter one after the other. What started that line
  is not known.
- Content hot reload (50): update the control plane, the nodes and the servers together, because an older node
  loses menu clicks of a newer server. What others hold, wear or drop changes at the switch, so a player whose
  pack is not ready yet sees a missing model on them for a moment. A vanilla block that shares its state with
  a custom block can look wrong until its chunk is sent again. Give an item with a cooldown an explicit
  group: without one, a new release can let a player skip a running cooldown. The work of a switch grows with
  players and figures, and the proxy keeps every pack of a connection in memory. The Releases page can name
  the wrong generation of a server. Items in imported maps lose Atoll's marks, but a command block in such a
  map can still hand out a marked item. A dev server with matches gets a new server for every release, and a
  game that was tried there with `game.reload` is not carried over. Nobody has watched a live change with two
  stock clients yet.
- Dev distro (28): do not put it on a host that also runs production, unless that host separates files and
  limits memory for each server in the kernel. A group of kind `dev` from an earlier version that combines
  matches with a saved world, or has a game without its manifest, can no longer be changed or taken away:
  remove it before the update. After the update a `dev` server in another environment can go on running until
  its node starts again. A disk that is slow or full can hold up all games of a server while a result is
  written. A staff member who watches a match there and gives up the way home becomes a player in creative
  mode. Restarting a running round with the build it already has does nothing. Every tried build leaves a
  revision of the template that nothing removes. After a session has ended, the plan of a deployment speaks
  of a new server although none starts, and the audit does not name the server.
- Service secrets (97): a deployment from Studio drops the secrets that the deployment before had, and
  nothing warns about it; grant them again on the command line. When the bundled lobby cannot start
  because a secret is missing, `atoll up` only points to the log. A plan names the secrets and the
  revision, and not the program that receives them. A name with a dot for an environment or a service is
  accepted and can never be used. Deleted names stay in the list for ever, and every start of a server
  with secrets reads the whole list. Secrets from an earlier version have no upgrade test of their own.
  The standalone proxy reads its keys from files as before.
- Way back after an upgrade (97): it ends when the next rollout of that group starts, also when a published
  release starts it; the plan of that rollout says so. A plan to go back names the revisions, worlds and
  hosts, and not the port and the environment, and Tern's panel leaves some of these details out. The audit
  does not connect a confirmation with what the node did afterwards. Checking a large server program again
  can hold up other changes for a moment.
- Scenes (48): a play or a stop that still waits for its server also reaches a player who left and came
  back meanwhile. If 32 console lines wait for one server, further ones are lost, a stop included. The
  plan names the scene by its ID and does not say that it replaces a running one. The camera waits for the
  terrain at both ends of a move and not for what lies between. A player who holds the sneak key after a
  skip can lose their seat, and a vehicle they were driving can still move. The same one-shot clip twice
  on one track plays once. A rig with a clip named `atoll:rest` can be published and then ends every scene
  that uses it. Starting a cast with thousands of keyframes can hold up the server for a moment. Studio
  gets slow with an entry of thousands of cues; there is no timeline editor. Nobody has checked with a
  real client that the fade covers the whole screen.
- Insights (90): only finished waits are counted, so a queue in which nobody moves looks like an empty
  one. A ticket that had expired and was let in a moment later counts as an ordinary wait. Publishing a
  very long chat filter holds up other changes while its exceptions are counted. If a player's departure
  arrives before the arrival and the history ends between the two, the number of players online stays one
  too low. With a history of one day, yesterday's figures stay visible until the first clean-up after
  midnight. A custom role that could remove a supporter needs `insights.read` for that now. The figures are
  written together with what they count, so a damaged statistics table would also stop logins and cases.
  Nobody has looked at the page on a phone or with a screen reader.
- Furniture (38): no real client has placed furniture yet, and nobody has measured what a client
  does with thousands of clickable boxes in view. Players place furniture only in the overworld of a
  server with writable terrain; the lobby has none, and matches show the pieces of their map without
  seats and actions. `furniture.remove` returns the item only to an owner who is on that server and
  has room; for everybody else the piece is gone, and the plan cannot say how many pieces a kind has.
  An administrator can plan a removal and needs an owner to confirm it, also for a single piece. The
  audit log names the server of a removal, not the piece or kind. Removing a kind with hundreds of
  pieces holds up other changes. An item that came out of a chest is outside the promise about
  crashes, and a player who sat at a crash can come back at the seat. At a slanted angle the solid
  blocks are those of the nearest quarter turn, so a corner of the model can hang over a free block.
  Without the resource pack a player cannot see or hit a piece and still cannot walk through it.
  Build worlds do not send the resource pack, and `/build undo` does not take back a piece. An
  operator can put a mob on a seat with `/ride`. An `on_use` that emits a game event never runs.
  The [furniture page](architecture/furniture.md#limits) has the full list.
- One test of the engine itself fails since step 24 (`ignore_loading` of the advancements: the
  folder it writes into is only made when saving is on, and the test turns saving off). CI does not
  run the engine's own tests, so nothing showed it. The furniture work found it.
- Games (94): the node that `atoll up` brings holds a lobby and two game servers and then has no
  room to replace one of them. In the check the lobby then did not follow a new release, and
  `game.deploy` answered "Placement blocked", until the group of one game was scaled to zero with
  `group.scale`; that server took more than 90 seconds to stop. `atoll status` showed no warning
  meanwhile, and no `game.*` operation removes the server of a game. With one game server the same
  answer comes for some seconds after a publication, while the lobby is replaced. A game that
  failed at playability can still be deployed to development, with a warning. The rewards of a game
  are not paid out anywhere yet. A draw in the Capture and Ring templates reads "draw wins". The
  plan of a deployment that changes only entries shows the same component before and after, and
  Studio shows some lines of a plan as raw JSON. The first build of a project downloads
  `wit-bindgen` and needs the Rust target `wasm32-wasip2`. The first scaffold of a game holds the
  write lock for about 3 seconds. One test runs at a time in an installation, and a token with
  `cms.write` can start it. Staff cannot push to a game whose open draft a token made, nor the
  reverse, and the answer is only "Kraken access denied". CI does not build a generated project.
  Nothing removes the reports and timelines of old tests. Random numbers that a component asks
  from the host do not count against its call budget; its time limit still ends it. Not tested: a
  restart or a restore with a deployed game (GM-043 in part), a host without any network (AI-008),
  and a rollout that fails by itself. Nothing was run on Linux by hand; CI runs the tests there.
- Tern (96): a mob in a draft has no 3D picture. The staged entry opens in the entry editor with
  every field, and the Models page lists the mob once it is published. Only Verify mode or
  `pack.check` names a bone or clip that the model lacks, or drops above the stack limit; review and
  publication do not look for them. Verify counts an entry that was released after the draft was
  opened as one problem and says that a review request accepts it. A cancelled request without a
  usage report stays charged at its reservation. Everyone with `assistant.use` spends the one budget
  of the network; there is no limit per person. A restart of the control process ends running
  requests, and a reload of the page loses the conversation. The drawer offers the first 50 released
  items as drops. Nobody has tried Tern with a real provider. These requirements name step 96 and
  are not built, and no open step carries them: AI-030 in part (a mob draft pins the chosen model
  and items, but nothing searches approved assets), AI-031 (a model generated from a brief), AI-036
  (editing a proposal in the panel) and AI-046. AI-034, AI-042, AI-044 and AI-045 are not built
  either; steps 50, 99 and 100 name them too. AI-035 and AI-043 exist for games since step 94 (a
  test in a limited child process, a report with five levels); Tern does not test its own drafts
  that way. The
  [assistant page](architecture/ai.md#not-built-yet) lists them.
- Live support (87): players have no web session yet, so a banned player cannot reach support. That
  is the web part of MD-041, and no open step carries it. There is no limit for a whole network, and
  the inbox reads every stored conversation after each change. Staff cannot shut one player out of
  support. A conversation stays with an owner who lost the role until someone assigns it, and Studio
  assigns by account ID, not by name. The game's chat field holds about 250 characters. After a crash
  a player can see one answer twice. Nobody has looked at the lines and at the clickable `[Reply]` in
  a stock client yet. The [guide](guide/support.md#limits) lists every limit.
- Model and mob editor (73): only published mobs can be chosen, not those in a draft. Group,
  instance, generation and release are typed by hand, from `instance.list`. The table shows the newest
  published revision of a mob, which a server on an older release may not run. CI does not run
  `cargo xtask wasm-traces` yet; run it by hand before a change to the sampler is merged.
  [Tern](architecture/ai.md#tern-the-studio-assistant) drafts a mob on a released rig (96). It does
  not generate a model from a brief (AI-031), so a person brings the `.bbmodel` file.
- Content editor (72): a model in the game's JSON format with another parent than the eight full
  cubes (stairs, `item/generated`, a model of your own library) is not drawn, though it can be
  published; tints, `display` and animated textures are not shown. Nobody has compared the preview
  with the game's own picture. A block cannot be given, only an item that places it. A give form that
  is closed and opened again while a delivery waits has forgotten it and is active again. Review and
  publishing accept a release whose pack then does not validate; the group stays on its last release
  and shows the reason.
- Restore, smaller follow-ups from its reviews: one heartbeat of the node before its first reports
  would let the control plane replace the servers of every group by itself. While a restored folder is
  still matched, a server that ends is recorded as lost whatever its own reason was, and the node logs
  nothing while the match waits for a server that still runs. No test asserts that a server's `data`
  folder survives the match; by reading it does. The removals are not synced to disk before the mark
  goes, so after a power loss at that moment the folder has to be restored again.
- Rust 1.101: CI stays on 1.100.1 until one change raises it. The Clippy of 1.101.0 reports at least
  `unnecessary_lazy_evaluations` in `crates/atoll-ui/src/shell/header.rs`; the engine checks passed on
  it. A developer machine that updates its stable toolchain sees such findings before CI does.
- Tests that can fail under load: three tests start whole installations or child processes and can run
  into a time limit when the complete test set runs in parallel on a busy machine. Each passed when run
  alone. They are the bundled lobby's pack offer in `crates/atoll/tests/up.rs`, the server lease test
  of `atoll-node` and the `queue` scenario of `managed_games` in `atoll-server`. The lease test
  (`spawned_processes_inherit_the_server_lease`) also fails without load now and then, with
  `WouldBlock`: in 4 of 80 runs on 25 December. The cause is not found; run it again. The restore drill
  and the spectating staff member were counted among these tests until they turned out to show real
  defects, which are fixed.
- A login that waits for the previous session of its account has two limits. With
  `[sanctions] cluster = true` the old session's disconnect is usually still on its way when the wait
  ends, so the login is refused once and the next attempt works. A player who cancels a waiting login
  and connects again can lose the place that a running match keeps for 30 seconds, and then lands in
  a lobby.
- The refusal for a player who is still arriving reads badly in Studio ("Try again in a moment Nothing
  was queued. Plan again in a moment."), and the descriptions of the four operations do not name
  `reason: "arriving"` yet.
- NPCs and holograms (49): the whole text of a hologram or a nameplate takes at most 4 KiB as it is
  sent, about 140 letters with a gradient. The server encodes texts while it holds a lock that every
  click and tick takes, and compares every world with every figure in each tick; both are bounded and
  not tuned. A change that a game queues just before a reset can reach the next match. Walls do not
  stop a click. Not tested: the click limits per player, a dialogue that closes when the NPC leaves
  the view, and a server start with a figure it cannot show.
- Custom items: a refused use on an entity also stops the entity's own answer. A player who holds an
  item that is cooling down or not permitted cannot mount a horse or trade with a villager until they
  hold something else.
- Item delivery: on 23 December one `item.deliver` was reported as delivered and did not show on the
  bot player; ten later deliveries did. It was not reproduced.
- Command line: the sign-in check for a session folder that other users can write does not look at the
  home directory itself and does nothing on Windows.
- Custom items: a crafting grid can show the result of the plain item. Nobody can take it.
- Menus: a click moves a player only where the proxy runs inside the control plane (`atoll up`), and
  only to a group of the same environment that is no `build` or `dev` group and has no waiting room.
  The values `rank` and `queue_position` show a dash, and the action `give_reward` is refused. The
  waiting times of kits and the limits of an approved operation are kept in memory: they start again
  with the process and do not follow a player to another server. An approval holds for every player
  who can open the menu. The audit log names the menu and its action, never the player who clicked.
  A menu or NPC that was brought to schema version 2 [blocks](guide/upgrades.md) the restore of a
  whole earlier release and one guarded rollout. Menus in the player's language are covered by tests;
  the bot tool cannot choose a language, so this was not seen on a running network.
- Accepted for v0.1, both requirements are marked SHOULD. A held custom item has no plain replacement
  for a player without the pack (CT-022): that player sees the item's base material, while menus and
  HUDs do fall back. A network can require the pack of a published release, and no open step needs the
  rewrite of inventory packets per viewer that this takes; it is the follow-up. Clans do not exist
  (NW-052): the `clan` chat channel has no membership source, party leaders manage their party, and
  clans would be a step of their own after v0.1.
- AI moderation assist: a provider that cannot be reached, refuses the key or answers with an error
  pauses it for the whole network until someone turns it on again with `moderation.assist.configure`.
  An unusable answer, a timeout or a rate limit fails only that case.
- Build tools: `build.edits`, the list of every builder's edits in a map, is for staff who hold
  `maps.audit` (owner, admin and the audit duty). Your own edits are in `build.history`, and
  every edit is in the audit log. Blocks placed or broken by hand are not recorded, and in a map with a
  region that is closed to a builder that builder cannot build by hand at all. Build worlds run inside
  the control process of `atoll up`. A save stops its world for about 0.4 seconds per 100 MiB. A backup
  does not hold the working copy of an open build world: a restore brings back the last save. If a
  backup starts while a project's last save runs, the restored project needs `build.abandon` first.
- Pack builds: building an older release again takes the current version of a library file that the
  release does not list. Keep the old pack instead of rebuilding it.
- Games: a game cannot allow or refuse damage, building or item use before it happens (GM-005). The
  [game host](architecture/game-host.md#not-yet-covered) lists this, and no open step carries it.
- Network: a running game cannot ask for a player to be moved to another server (NW-021). Steps 51, 55
  and 56 share the requirement, are marked done, and do not implement it.
- Client checks: resource packs, sounds and listener replacement still need a check with an unmodified
  Java client. A person has to do it.
- **Operations**. Backup replication to S3-compatible storage (CL-042) and metrics export (CL-046) remain
  open. The container examples package native processes. No container or Kubernetes/Agones scheduling driver
  is planned (CL-037).
- Animation: the opt-in reference model corpus test stays ignored until a corpus is provided.
- Lobby: the full 200-bot comparison with the generic profile on the large map and optimized Linux
  measurements belong to step 30.
