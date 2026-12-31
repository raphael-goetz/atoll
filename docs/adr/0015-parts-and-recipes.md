# ADR-0015 · Parts and recipes

**Status** Accepted · **Date** 2026-12-30

## Context

A team can register a quest type and publish entries today. Managed servers
still select a fixed set of types. A match can report a result, but cannot
carry a player's quest between servers. Staff need a working page as well as
an editor. If any one of these changes requires rebuilding Atoll, a growing
team may have to write a second content system.

## Decision

Make Atoll a library of concepts with a ready-to-play default assembly.
A **part** is one installable folder. A **recipe** connects concepts using
named, typed inputs and outputs. The nine concepts are **definition, subject,
place, state, event, condition, action, right and view**. Steps and connections
have permanent IDs. A team can use a part, set its inputs, change one inner
recipe, replace the whole part or take a library into another program.

The following is the target contract. Atoll's own parts use the same public
interfaces. Add a missing capability publicly or do without it.

- Accept a folder or a Git address pinned to a full commit. Lock exact versions
  and file digests for offline use. Resolve ownership, dependencies, references,
  replacements and rights before activation. A substitute must supply every
  contract in use. A failed check keeps the last working set.
- Ship types, texts, pack files, tests, recipes and pages alongside Rust
  WebAssembly components. A game is a match recipe of one or more callable
  steps. Declare each function's ports once. A service runs on demand
  for a network event or operation, receives pinned definitions and permitted
  state, and returns proposals. Inactive services keep only an index entry and
  do no tick work. Bound the work of the entire assembly. Keep 20 ticks per
  second and idle management memory below 256 MiB, with at most 64 MiB of it
  for a hundred idle parts.
- Keep keyed records outside Kraken. The host supplies only declared reads
  and authorized facts. Freeze the entire recipe's reads. Check every version
  and commit changes, receipts, audit and pending notifications together.
  Apply a delivery once per recipe and record. Pay once per enrolment and
  slot, even across restores. A type can name the field that says how often
  its entries start over: once, every day or every week. The host alone reads
  the clock and the network's time zone, and pays once per enrolment, slot
  and period. A service can neither name nor move a period. Only the host
  moves money, within approved prices and limits. It handles export, erasure
  and retention. Public events carry only reviewed fields and a replay cursor.
- Give each operation its own name, schemas, risk and right in the shared
  registry. Check the intersection of caller, installation policy and part
  grants at execution. Dependencies confer no authority. An operation about
  one player or one entry only names them. The host finds both and chooses
  the version of the entry, so no caller can bring terms of their own. A part
  that names a step of another part needs every right behind it, also when a
  third part has filled that step. Only the author of the recipe does not
  answer for what others put into it. A function that changes its own part's
  records stays closed until its author puts a right on it. Render
  descriptions with trusted Studio controls, with no supplied HTML or scripts.
  Keep the seven areas. Manage parts under **Settings → Parts**. Pages default
  to **Content**.
- Let a part talk to players in three ways: words for a click, lists and chat
  commands. A list is one function called for each entry and a few messages.
  It has its own format, because a page is made of operations, rights and
  forms, and a player has none of them. One format for both would make each
  harder to read.

The host owns sign-in, rights, human confirmation, audit, privacy, moderation
guarantees, seats, payments, transactions, the sandbox and the engine. A part
can replace a ranking policy or an appeal page. It cannot grant an occupied
seat or let the issuer decide an appeal.

A part is a separate work that talks to Atoll through data and the permissive
SDK. Its author chooses its license. Atoll libraries and third-party material
retain their own terms ([ADR-0012](0012-licensing.md)).

## Consequences

We take on versioned public interfaces, validation and failure isolation.
Arbitrary Rust cannot round-trip through a visual editor. A genuinely new
engine observation or control can still require a host release. Before release
we change formats directly. When games move out, remove the template list and
the first Ghost House design together.

## Alternatives considered

- **Custom schemas alone** leave behavior and the staff workflow closed.
- **Native code or browser scripts** would give authors access outside the
  sandbox and the trusted confirmation path.

## Verification

Run `atoll part check examples/parts/beacon-quests`. It checks the files
offline and lists what the host still misses, which is nothing for this
folder. Three tests take the same folder without a change:

- `beacon_quests_reaches_a_server_from_an_empty_network_and_retires_safely`
  installs it, publishes its content and removes it again.
- `beacon_quests_retries_conflicting_rounds_and_replays_one_payment_after_restart`
  covers rounds and clicks that arrive twice or at the same time, and a right
  that is taken away in between.
- `beacon_quests_survives_transfer_restart_and_a_lost_receipt` plays the quest
  in a running network, from the lobby to an arena and back. The arena crashes,
  the answer to the last click gets lost and the power fails.

`a_player_finds_a_quest_with_a_command_and_finishes_it_in_the_lobby` lets a
player type `/quests`, accept a row, win a round and light the beacon on the
lobby's own map. The rows show every step. Before the round, staff let that
player start the quest over.

Next, move Ghost House, Parkour, Ring and Capture out together. Reuse the same
key block in an escape room without changing Atoll.

## Evidence

- [Managed content selection](../../crates/atoll-ops/src/follow.rs), `grant`,
  and [the guest contract](../../crates/atoll-game-sdk/wit/game.wit).
- [Kraken](../requirements/cms.md), KR-001–008, and
  [durable progress](../requirements/gameplay.md), GM-028–032.
- [Operations](0005-operation-registry.md), [game isolation](0009-game-authoring.md),
  [human approval](0011-ai-clients.md) and [privacy](0013-security-and-privacy.md).
