# Social authority

The control installation owns relationships, parties and visible presence for
one or more networks. See [network requirements](../../docs/requirements/network.md)
NW-017, NW-021, NW-037, NW-042–044 and NW-051–052, and
[moderation requirements](../../docs/requirements/moderation.md) MD-018.
The [wire contracts](../atoll-types/src/social.rs) use a network-local
`PlayerRef`. Names, UUIDs, addresses and external accounts stay out of social data.

## Operation boundary

Use `atoll_auth::registry()` and a fresh `Authenticator::linked_context` for
each player request. The [directory adapter](../atoll-auth/src/players/mod.rs)
checks the live link and resolves any supplied reference in the authenticated
network. A session epoch or game handle alone grants no operations. Staff
use an interactive session scoped to that network and the separate
`duty.social` assignment. Staff credentials cannot act as another player.

| Operation | Exact grant | Input and effect |
| --- | --- | --- |
| `social.overview` | `social.read` | `{}` returns the caller's settings, visible contacts, pending offers and filtered party. |
| `social.lookup` | `social.read` | `target` returns coarse presence or null. |
| `social.friend` | `social.write` | `target` and `action` request, accept, refuse, remove, block or unblock. Remove can withdraw an outgoing request. |
| `social.party` | `social.write` | An [action](../atoll-types/src/social/party.rs) creates, joins, leaves or manages a party. Accept and decline name the party and the exact invitation. |
| `social.preferences` | `social.write` | Replace all five visibility and contact settings. |
| `social.inspect` | `social.inspect` | Staff can bypass ordinary presence preferences. Concealed or unknown targets still return null. |
| `social.hide` | `social.moderate` | Set or clear staff concealment for `target` with `hidden`. A concealed person appears in no list and causes no live event, the counts of connections stay true, and only staff who may act on people can still look up the exact name. The audit row records a digest of `target`. |

Use [dry-run, plan and apply](../../docs/architecture/operations.md).
The [registry adapter](../atoll-ops/src/social.rs) keeps reviews private and
rechecks the actor, link, affected row revisions, deadlines and policy before
writing. Retry an authorized apply with the original request ID, plan and
input. A conflicting request requires a new plan. Propagate every transaction
error. Domain changes, receipt, audit and one `social.changed` event commit
together. A retry or unchanged state produces no extra social event.

### In-game commands

The [proxy](../atoll-proxy/README.md#player-social-commands) uses a separate
[game-session adapter](../atoll-auth/src/players/game.rs). Only the owning
trusted edge can present the host's session handle. Each transaction checks
the current epoch and derives the player and network from that proof.
Player input selects a narrow action and a local name or invitation ID.
Mutations use the same domain rules, social event and redacted proxy audit.
Game sessions receive no registry grants or staff concealment controls.

## Limits and consistency

* Each player can have 200 friends, 64 incoming and 64 outgoing requests,
  256 blocks and 32 incoming party offers. Duplicate or crossed requests
  cannot establish a friendship. Accept the existing request explicitly.
* A block in either direction removes both sides of a friendship, both
  request directions and offers between the two players. Unblocking restores
  nothing and cannot remove the other person's block.
  A block plan pins the caller's block-list revision. A concurrent acceptance
  still gets cleared. A later change to the block list requires a fresh plan.
  A party leader can still mute or kick a known member who blocks them.
  Neither operation reveals a concealed account.
* A party can hold 16 members and 32 outstanding offers. An offer lasts
  60 seconds and reserves no seat. The serialized writer checks capacity
  again on acceptance and cancels other offers to the joining player.
  Ownership changes cancel the previous leader's offers.
* A disconnect starts 120 seconds of grace. A linked player joining offline
  gets the same deadline. A transfer changes the epoch without starting
  grace. On departure, the earliest joined connected member succeeds the
  leader, falling back to join order if everyone is disconnected. The last
  departure deletes the party.
* All deadlines are exclusive. Reads and mutations enforce expiry even if
  the worker is late. The registry maintenance timer runs `maintain` over the
  durable deadline index. Each due party is checked again inside its own
  write transaction. Restart and duplicate timer runs are safe.

The player's row version, the party's membership revision, the network's
social revision and the store's outbox cursor have different purposes.
Membership and leadership changes advance the roster revision. Pending offers,
local mutes and grace status can change without altering the seat count.
A player row version alone cannot validate a cached view of other players.

## Edge integration

1. Use the [player registry](../atoll-auth/src/players/sessions.rs) for login,
   transfer and disconnect. It updates social state in the session transaction.
   For each new epoch pass the verified output of
   `atoll_moderation::policy::address_tokens` to `Authenticator::bind_social_peer`.
   The private keyed selectors expire on disconnect, transfer or erasure.
   Without them an applicable address restriction can deny unrelated players
   because their eligibility cannot be established.
   Report verified activity through `Authenticator::player_activity` with a
   strictly increasing sequence starting at one for each new epoch. Until the
   first report, an online player has no destination category and cannot
   automatically follow. Public presence groups all game phases under `game`.
2. Read `overview` for authenticated local sessions and `tx.outbox_tail()` in
   one snapshot. Bind each edge to its authorized network. Use
   `subscribe(store, network, cursor)` on the control host, checkpoint the
   returned event sequence after processing, and deduplicate replays. The
   payload names only a network, change class and revision. Refresh relevant
   views in the new snapshot. Reconcile from a fresh snapshot after a gap.
   Never forward raw store events to players.
3. Before displaying an offer, pass the recipient, current epoch and
   projected offer to `invite_delivery`. Display only `Pending`. Use the
   invitation ID to deduplicate delivery. Before chat dispatch call
   `audience` for each recipient. [The pure policy](src/policy.rs) checks
   both block directions, visibility, preferences, group membership, local
   mutes and the effective network decision. Requests use the `direct`
   channel and invitations use `party`. Missing facts required by moderation
   fail closed. Lifting a group mute never revokes a network sanction.
4. For an automatic move call `follow` with both session epochs, the leader
   and the reviewed party revision. Only a lobby or a waiting game at both
   ends can return `Eligible(MoveRequest)`. Queueing, spectating and active
   matches are left alone. Hidden or blocked contacts get generic refusal
   even when the supplied epoch is stale.
5. Trusted routing reads `roster`, never the viewer-filtered `PartyView`.
   Call `reservation_roster` inside the seat transaction with the reviewed
   membership revision. If it fails, keep the ticket and reserve nothing.
   For each member, call `admission_allowed` with the current epoch, proposed
   group and server, and the admission action. This rechecks the verified
   session and effective sanctions against the proposed destination. Check
   generation, maintenance, access, capacity, queue and release compatibility
   before reserving every seat together. Recheck follow eligibility at the
   final decision. Only routing and the destination can confirm arrival and
   report a `MoveOutcome`. See [ADR-0010](../../docs/adr/0010-proxy-and-admission.md).

The [admission authority](../atoll-control/src/admission.rs) rechecks
membership and sanctions while allocating party seats. The social core runs
without a proxy or an external broker. Run `cargo test -p atoll-social` for
transition, race, deadline and policy tests, and
`cargo test -p atoll-ops --test all social::` for credential, audit, plan and retry checks.
