# Chat dispatch and evidence

Step 83A provides an engine-independent [pipeline](../../crates/atoll-chat/src/pipeline.rs),
[shared contracts](../../crates/atoll-types/src/chat/mod.rs) and
[registry handlers](../../crates/atoll-ops/src/chat.rs). The Java adapters in
part B own validation, command handling, connection state and actual transport.
The boundaries follow [MD-016–023](../requirements/moderation.md),
[NW-010 and NW-052](../requirements/network.md) and [RT-015](../requirements/runtime.md).

## Listener dispatch

[`atoll up`](../../crates/atoll/src/up.rs) enables chat and shares its history
with the audited registry. The [proxy binary](../../crates/atoll-proxy/src/main.rs)
enables dispatch when a sanctions authority is configured. Embedding hosts
can call `Proxy::with_chat` on a
listener that has the same network's [sanctions edge](../../crates/atoll-proxy/README.md#network-sanctions).
One [hub](../../crates/atoll-proxy/src/chat.rs) per listener owns the pipeline,
so quotas and evidence survive backend switches. The synchronized edge cache
supplies final enforcement under its lock. Each attempt adds a delivery record
without text to a 256-entry ring, which `ChatHandle::records` returns.

The [authority](../../crates/atoll-proxy/src/sanctions/authority.rs) checks
the network and server credential before serving configuration. The listener
checks the committed head before accepting Java connections. It then waits
for this network's `chat.config.update` events and reloads the head on every
timeout or reconnect. Reading the outbox cursor and revision in one transaction
closes the gap between a snapshot and the next subscription. Failed updates
suspend chat until reconciliation. `ChatHandle::revision` reports the active
revision or `None` while suspended. Idle maintenance also expires old captures.

| Input | Channel key | Audience |
| --- | --- | --- |
| Plain chat | `public` | Players on the sender's current backend |
| `/g`, `/global` | `global` | Every player on the listener |
| `/msg`, `/tell`, `/w`, `/dm`, `/whisper` | `direct` | One currently visible contact on the listener |
| `/r`, `/reply` | `direct` | Last successful partner, subject to the same checks |
| `/pc`, `/partychat`, `/party chat` | `party` | Members of the sender's party, read from the social authority |
| `/sc`, `/staffchat` | `staff` | Listener staff in `switch_staff` |

`with_network_channels` registers `global` and `staff` as custom channels
when a configuration lacks them, inheriting the public filter and rate limits.
Custom channels use private retention with
capture off by default, so the public buffer and reports cover server chat.
Recipients see `<Name> text` with the channel label outside the approved
body. Missing or hidden targets receive the same generic refusal. The
listener requests an audience from the authenticated authority for each
attempt. The authority evaluates both directions of visibility and blocking
in one read transaction, including party mutes and message preferences
for private contacts. The response carries only permitted references and
the current party ID when applicable. A failed request permits no send.
The listener also applies the recipient's Java chat mode: "Commands Only" and
"Hidden" receive no player chat. The client's text filtering flag changes
nothing, see [the flag](#text-filtering-requested-by-the-client).

### Secure chat across switches

Design choice: the proxy terminates secure chat. It never verifies, stores or
forwards a client message signature.

- Every public chat packet from the client ends at the proxy. Its signature,
  salt and last-seen list are read by the
  [wire adapter](../../crates/atoll-wire/src/chat.rs) only to validate the
  frame and are then dropped.
- Approved text goes to each recipient as unsigned disguised chat with the
  engine's raw chat type, never as a player chat packet. No signature
  therefore exists that could stop verifying after a backend switch.
- Signed commands lose their argument signatures. Commands the proxy does not
  handle reach Pumpkin as ordinary unsigned commands with their original text.
- Only the current backend receives the acknowledgement offset, including for
  rejected messages and commands, so its last-seen tracking stays consistent.
- On a switch the listener sends Reset Chat during configuration and replays
  the player's latest unexpired chat session (the profile key, not a message
  signature) to the new backend after Join Game. Chat typed during the
  configuration handoff is refused with a notice instead of reaching the old
  backend.

Consequences:

- Attribution comes from the proxy's authenticated session, not from the
  player's signing key. Delivered messages carry no Mojang-verifiable
  signature, so a stock client's own chat report (the vanilla report screen)
  has no signed messages to attach. Atoll's `/report` and case evidence are
  the supported path.
- Backends must not enforce secure profiles. They already run with chat
  reports disabled.
- A client with "Only Show Secure Chat" shows these messages. The 26.4.1
  client applies that option to player chat packets only, and its handler for
  disguised chat never reads it. This was read in the client's code on
  26 December and not seen on a screen. The automated checks use offline bots
  that send synthetic 256-byte signatures before and after a switch, and
  assert that recipients only ever receive unsigned disguised chat and never
  a player chat packet
  ([bot scenario](../../crates/atoll-testkit/tests/all/proxy/sanctions/chat.rs)).

Remaining limits:

- An audience request is limited to 4,096 candidates, and a relayed
  message evaluates at most 4,096 remote candidates.
- Clan chat has no membership source. The social authority
  ([atoll-social](../../crates/atoll-social/src/lib.rs)) has parties but no
  clans, so `clan` exists only as a policy route and a command classification.
- Behind a proxy, `/say` and `/teammsg` from players are refused. Team
  membership and operator levels live on the backend, which has no pipeline
  of its own. Console and command block announcements still work.
- Programmatic sends in a player's name exist only on standalone servers
  (`RunningEngine::chat_as`). The proxy has no extension API for them yet, and
  a forwarding backend refuses them.

## Cross-proxy relay

Several proxies of one network share one session authority: the
[authority](../../crates/atoll-proxy/src/sanctions/authority.rs) behind
`POST /sanctions` that already owns every player session, the
[cluster](../../crates/atoll-proxy/src/sanctions/authority/cluster.rs) leases
and the social audience checks. The relay runs on that link because it is the
only component that knows which proxy owns which session and on which backend
each player is. It authenticates each proxy by its server credential, the
same way as every other session call. The relay needs no broker, no new
service and no new dependency. In `atoll up` and other single-proxy networks
the authority reports no peers, and the listener relays nothing.

The authority holds the shared session lock during storage writes and
cleanup, so slow storage can delay session changes on every listener.

1. **Origin.** The sender's proxy runs the full pipeline: sanctions, rate
   limits and filters. Only an approved message reaches the relay, through
   `Pipeline::dispatch_relaying`. A rejected, filtered or held attempt is
   never relayed. The approved representation goes into a bounded local
   queue (256 messages). The record gets `relayed` if the queue took it and
   `relay_unavailable` if not. One task posts the queue in order, at most 32
   messages per request. A refused message, or one that a full mailbox
   dropped, adds `relay_unavailable` to the sender's record. The record never
   claims delivery on another proxy.
2. **Authority.** For each message the authority checks that the posting
   proxy owns the sender's current session and epoch and that the session's
   player reference is the stated sender. A proxy cannot inject chat for a
   player it does not own. The authority then groups the players of other
   proxies by owning proxy. It keeps only the players on the sender's backend
   for server chat and only the target for a direct message. For each
   receiving proxy it evaluates the same social check as a local send
   (blocks in both directions, visibility, party membership and party mutes,
   message preferences). The envelope it queues carries only that proxy's
   permitted players. No proxy learns about players it does not host.
3. **Recipient.** Each proxy polls only its own mailbox (1,024 envelopes) with
   a cursor that acknowledges what it processed. It delivers through
   `Pipeline::receive`, which applies local membership, staff status and
   client chat settings, records a `received` delivery record and captures
   evidence under the original message ID. A `/report` on the receiving proxy
   therefore preserves relayed server chat. Message IDs seen recently are
   delivered once.

Order is kept per sender and channel, because one task posts in order, the
authority numbers envelopes under one lock and each proxy reads its mailbox
in sequence. A proxy that stops polling fills only its own mailbox. Further
envelopes for it are dropped and reported to the sender's proxy. Other proxies
and the sender never wait for it. A restarted or replacement process polls
without a cursor and starts at the head. Envelopes for sessions of the
previous process are discarded, so nothing is delivered twice.
`/msg`, `/reply` and `/report` resolve a name on other proxies through the
authority, which answers only for a player the requester may see.

## Chat that backends produce

A message a player authors passes one pipeline exactly once before any
player sees it. That pipeline belongs to the component that owns delivery to
the player's client, whichever way the message was produced. The one exception
is `/msg` with its aliases `/tell` and `/w` on a standalone server, where
players log in without a proxy: the engine delivers it itself, without
filter rules, quotas or evidence.

| Producer | Standalone server | Backend behind a proxy |
| --- | --- | --- |
| Public chat | Engine adapter | Proxy |
| `/me` | Engine adapter, shown as `* name body` | Proxy command, public route, relayed like public chat |
| `/say` from a player | Engine adapter, shown as `[name] body` | Refused by the backend |
| `/teammsg`, `/tm` | Engine adapter, team members only, shown as `[team] <name> body` | Refused by the backend |
| `/msg`, `/tell`, `/w` | Engine, no pipeline and no filter | Proxy command, direct route |
| Extension or game send in a player's name | `RunningEngine::chat_as` | Refused by the backend |
| Console, command block, game system messages | Not player chat: no pipeline | Not player chat: no pipeline |

Engine patch P048 fires a cancellable `PlayerCommandChatEvent` before `/me`,
`/say` and `/teammsg` deliver anything for a player (see
[the patch log](../../vendor/PATCHES.md)). The
[standalone adapter](../../crates/atoll-pumpkin/src/chat.rs) cancels it and
dispatches the body on the public policy: sanctions, the network filter, the
player-wide quota, the flood window and evidence are the same as for chat.
A forwarding backend cancels it and tells the player the command is not
available, so nothing a player authors bypasses the proxy. The proxy owns
`/me` (and `minecraft:me`) itself. The backend never receives the command, and
the relay carries the emote style to other proxies. A muted player's `/say`
and `/teammsg` stop at the proxy's command policy before forwarding.
Server-authored messages carry no player reference, so they cannot be
attributed to a player.

## Standalone Java servers

The [engine adapter](../../crates/atoll-pumpkin/src/chat.rs) handles public
chat after Pumpkin's validation and spam checks, and the chat commands and
sends listed in the previous section. It respects event cancellation,
recipient lists, isolated worlds and client chat preferences. It consumes the
event before Pumpkin's default logging and broadcast. Direct servers have a
local, in-memory policy and no network sanctions authority. See
[standalone settings](../../crates/atoll-server/README.md#standalone-public-chat).
Forwarded engines do not dispatch the same message twice.

## Part B integration

The following requirements also apply to future producers, including
extensions and adapters that verify player signatures. The listener above
uses the unsigned delivery path. Its Reset Chat starts a fresh backend
session and no signed player message crosses that boundary.

1. Bind one `Pipeline` to an authenticated network. Initialize it from
   `config::load` in the control store or a trusted replica of that snapshot.
   On a committed `operation.applied` for `chat.config.update` in this network,
   fetch the current revision and call `install` for newer versions. Reconcile
   on reconnect. Keep quota state across switches. Stop dispatch if a required
   update cannot be verified or installed.
2. Run the pinned engine's validation and secure-chat processing before mutable
   handlers. Keep the immutable packet, chat session, signature chain, last-seen
   data and message acknowledgements on the connection. Preserve cancellations.
   Preprocess commands and resolve aliases, including namespaced forms, after
   any rewrite. Apply [command policy](../../crates/atoll-moderation/src/policy.rs)
   at the final command boundary. Every chat-producing command, extension and
   programmatic send must enter the same final dispatch exactly once.
3. Build `Message` with the network's authenticated `PlayerRef`, final `Route`,
   final candidate UTF-8 body, original client timestamp and `Origin`. Build
   `CheckContext` from the current host session including epoch, group, server,
   locale and verified peer selectors. The server clock supplied separately to
   `dispatch` controls sanctions, quotas and retention.
4. Supply the same network's synchronized `Enforcement::Edge` or a complete
   authority `Snapshot` of applicable unrevoked terms including address matches.
   A disconnected edge can use its verified grace period. A stale or incomplete
   edge denies dispatch. The pipeline replaces the producer's action with the
   canonical channel check, even for an incoming command or help classification.
5. Supply one consistent `Audience` view of the current social state. The
   [social authority](../../crates/atoll-social/src/lib.rs) supplies membership.
   Resolve the exact group, apply its local speaking
   mute, and check blocks and identity visibility in both directions. Return
   false for unknown membership or visibility. Omit hidden players and never
   substitute a real identity for a disguise. Return `Preference::Hide` when
   settings are unavailable.
6. In the delivery callback recheck the current connection generation, enqueue
   exactly the approved `Delivery` and return true only on success. A stale route
   or failed enqueue returns false. No mutable handler may run after this gate.
   The returned `Dispatch` groups acknowledged sends by exact display, and can
   report both delivery and partial failure. It describes host acceptance.
   Protocol acknowledgement and client rendering remain connection concerns.
   Never send the record, recipient lists or per-recipient failures to the author.

| Input | Canonical policy key | Recipient source |
| --- | --- | --- |
| Public chat | `public` | Active public audience |
| Direct, including `/msg`, `/tell` and `/w` | `direct` | One resolved target |
| Reply, including `/reply` and `/r` | `direct` | Last successful partner supplied by the session owner |
| Party or clan | `party` or `clan` | Members of the specified group |
| Registered custom route | Its registered name | Members of that channel |

Update reply state only on a successful direct send. Resolve the partner again
against live membership, blocks, preferences and visibility. Missing, blocked,
hidden and unavailable destinations have identical sender feedback. A player
who is muted reads where, for how long and why, once when the mute starts and
for every attempt. Any other restriction, including a mute that reaches a
player only through a shared address, answers "Chat is unavailable." Registered
custom channels cannot impersonate built-in routes. Group administration belongs
to the social authority. Removing a local mute cannot clear a network restriction.
A mute that names `atoll:all` covers every key in this table, also of routes that
are registered after it was issued. Help, `/support` and `/appeal` stay open.

### Provenance for adapters that verify signatures

Only the verified adapter may create `Origin::Verified`. Supply the current
session epoch, signed stream index, signature fingerprint and BLAKE3 of the
**original validated body** before edits. The fingerprints correlate the packet.
They confer no authenticity. The adapter must keep the original timestamp and
signing metadata immutable and match the original packet on the same connection
before forwarding it. An invalid or cancelled input, signed input without its
timestamp or mismatched epoch receives no callback.

- `PreserveOriginal` permits forwarding only that matching, untouched signed
  body. Keep decoration separate from signed content. Never sign a replacement
  on a player's behalf or reinterpret a signed command as signed public chat.
- Use `Unsigned` for permitted unsigned sources. `Modified` covers rewritten
  bodies and masking by a filter rule. Render these as literal unsigned or
  system output. Never send the unmasked body alongside a mask, including as a
  signed fallback, hover field or translation argument.
- Maintain signed ordering and acknowledgement state across backend changes,
  including suppressed messages. Reject late packets from former generations.
  Do not reset the chain, fabricate receipts or replay a previously accepted
  message. Preserve client settings and plugin registrations. Test malformed,
  unsigned, cancelled, decorated and signed inputs across a switch at every pin
  update. See [the pin](../adr/0003-minecraft-versions.md) and
  [proxy boundary](../adr/0010-proxy-and-admission.md).

## Configure and inspect

Use the [registry workflow](operations.md) with an authenticated network scope.
The default configuration starts at revision zero with an empty `default`
profile at revision one. All four built-in channels use the same initial limits.
A separate rule revision follows each publication of a named profile.

| Operation | Grant | Input and result |
| --- | --- | --- |
| `chat.config.get` | `network.write` | Empty input returns active filters, channels, public limits and revision |
| `chat.config.update` | `network.write` | Supply `expected_revision` and one `change`. Apply requires human confirmation and returns the new revision |
| `chat.filter.get` | `network.write` | Read immutable rules by `name` and `revision`, including retired versions |
| `chat.filter.evaluate` | `network.write` | Supply a candidate `profile` and synthetic `text`. Returns only the action without charging or dispatching |
| `chat.delivery.list` | `moderation.evidence` | Latest public outcomes with `limit` from 1 to 100 |
| `chat.evidence.public` | `moderation.evidence` | Resolve `id` to the public variants, confirmed recipients and any held text |
| `chat.evidence.investigate` | `moderation.evidence` | Interactive staff submit `case_id` and `id` under a matching live case grant |
| `chat.evidence.mine` | Linked player's `privacy.export` | Read `id` as its verified author or actual recipient, without the audience |

Use `change.filter` to replace an ordered rule list. An example configuration
proposal for the initial network follows.

```json
{
  "expected_revision": 0,
  "change": {
    "filter": {
      "name": "default",
      "rules": [
        {"matcher": {"exact": "approved phrase"}, "action": "allow"},
        {"matcher": {"pattern": "sample"}, "action": "mask"},
        {"matcher": {"fuzzy": {"text": "example", "distance": 1}}, "action": "hold"}
      ]
    }
  }
}
```

Use `change.channel` for a complete descriptor and `change.public_window` for
public limits. A custom channel uses the `members` audience and private retention.
Use `remove_channel` for a custom channel or `remove_filter` for an unused
profile. The authority compiles the entire candidate before publication and
commits policy, immutable filter revision, audit, receipt and outbox together.
Reverting a rule set means publishing its old rules as a new revision.

[Matching](../../crates/atoll-chat/src/filter.rs) uses NFKD, lowercase conversion,
a curated set of confusables and digit substitutions, and removal of combining
marks and separators. This lossy comparison can conflate unrelated words.
It covers common substitutions, with no claim of full Unicode confusable coverage.
Exact means whole folded message. Pattern means literal folded substring,
including across punctuation and spaces. Fuzzy uses scalar Levenshtein distance
one or two on substrings. The first matching rule wins across all indexes.
A mask replaces the entire body with `***`. Holds never dispatch automatically.

The filter accepts at most 4,096 input bytes and 4,096 expanded scalars.
Each profile allows 8,192 rules, 256 KiB of folded keys and 64 fuzzy conditions.
Over 8,192 pattern hits or 524,288 edit-distance cells fails the evaluation.
A failure records only a diagnostic category and rule revision in tracing.
The rejected attempt has no captured text. [Rate limits](../../crates/atoll-chat/src/limits.rs)
charge a player-wide and a shared channel bucket before evaluating rules.
The rolling flood window spans channels. A repeat fingerprint is specific to
the sender and canonical channel, including replies. Full tracking tables deny
new entries until space expires.

### Text filtering requested by the client

A Java client sends a text filtering flag with its settings. It copies the
flag from the profanity filter of the player's Microsoft account, where it is
often on. In Atoll the flag masks nothing: the player reads what everybody
else reads. Only a `mask` rule of the network's filter masks a message. It
replaces the whole message, not single words, and does so for every recipient
alike. The rules apply to every message that passes the pipeline, which leaves
out [`/msg` on a standalone server](#chat-that-backends-produce). Add a rule
with `chat.config.update`, or in [`[server.chat]`](../../crates/atoll-server/README.md#standalone-public-chat)
on a standalone server.

## Evidence lifecycle

Attach `pipeline.history()` to the correct network's authenticated request
context with `Context::with_service`. Use `Authenticator::context` or a fresh
`Authenticator::linked_context` and the real transactional audit sink. All
user reads go through the registry. It audits successes and denials with hashed
message and case references, rechecks authority and withholds results on audit
failure. A linked player's request uses their authenticated reference. For a
private investigation the case authority must also attach a fresh
`Investigation` bound to this network, reviewer, exact message, case and
exclusive deadline. Neither a case number nor a staff grant alone suffices.

The [rolling buffers](../../crates/atoll-chat/src/evidence.rs) are memory-only.
Public capture defaults to 900 seconds and 64 MiB. Private capture defaults to
off and requires `moderation.evidence` for both proposer and confirmer to enable.
Each retained channel also evicts the oldest entry from an author when
that author would exceed 256 records, including rejected attempts.
Each enabled private channel gets a separate window. The maximum combined
budget is 256 MiB per network. The budget counts encoded bodies, record metadata,
audience references and queue nodes. Allocator overhead and temporary copies
are outside this count. Oversized entries are discarded whole. Reads enforce
the exclusive expiry instant. Call `History::expire` on idle maintenance ticks.
Changing limits clears the affected buffer. Disabling collection drops that
channel's data. A skipped configuration revision clears all buffers.

Every attempt returns a delivery record. Disabled private channels retain no
record or review body. For a public report call `freeze_public` with the
authenticated reporter, case and message IDs. It requires a confirmed send to
that reporter. The owned case copy includes the outcomes, exact displays,
audiences, capture and preservation times and a BLAKE3 digest. Never send the
case copy to the reporter. Missing and expired references are unavailable.
Step 84 owns atomic case persistence, integrity checks and review access.
An [erasure](privacy.md#durability-and-erasure) commits a row in
`chat.erasures`. Every registry read applies it first, and every listener
applies it with its next policy refresh, about once a second: the player's
messages leave the buffers, their reference leaves the recipient lists of
other messages, and nothing of theirs is captured again. Text that others
wrote stays. Messages waiting in the relay for another proxy are dropped too.
The row is pruned after 25 hours, when no window can reach back.
Restarting the process discards ordinary buffers and local quota state. Preserved case copies follow the [case retention](cases.md#retention-and-erasure).

## Reproduce the checks

```sh
cargo test -p atoll-chat
cargo test -p atoll-ops --test all chat::
cargo test -p atoll-chat --test evidence public_burst -- --nocapture
cargo run -p atoll-chat --release --example filter_bench
```

The [benchmark](../../crates/atoll-chat/examples/filter_bench.rs) times one
thread evaluating 20,000 synthetic 500-byte messages with 5,000 literal
patterns and 50% hits. Compilation, audience lookup and transport are excluded.
The separate burst test drives the pipeline at 100 messages per virtual second
and verifies early eviction against an 8 KiB public budget.

The final step 83A release run processed 179,918 messages per second with 10,000
matches. In the 1,000-dispatch burst test, seven entries occupied 7,581 bytes.
Rerun on the intended host and with representative rules before sizing a network.
