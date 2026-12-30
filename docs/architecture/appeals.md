# Appeals

Step 85 lets a sanctioned player contest a decision. The
[appeal model](../../crates/atoll-moderation/src/appeals.rs) reuses the
[case](cases.md) of the sanction, its claim and revision rules, the
[sanction decisions](../../crates/atoll-moderation/README.md#make-and-review-a-decision)
for any change and the privacy registry. It covers
[MD-028, MD-030 and MD-031](../requirements/moderation.md#reports-cases-and-appeals).

## File an appeal

Only the sanctioned player can appeal, and only their own sanction.

- On the web, a linked player session calls `moderation.appeal.mine` to
  see their sanctions, the player-facing explanation, whether an appeal is
  accepted now and each outcome, then `moderation.appeal.file`. Linked
  sessions are not subject to sanctions, so this is the way to appeal while
  banned. **No installation can use it yet:** only Rust code can create such
  a session, with
  [`Authenticator::linked_session`](../../crates/atoll-auth/src/players/links.rs),
  and no HTTP route or operation calls it. Until one exists, a banned player
  cannot file an appeal.
- In game, `/appeal <reason>`, `/appeal <sanction> <reason>` and
  `/appeal status` run [before the sanction gate](../../crates/atoll-proxy/README.md#appeals-in-game),
  so they work while muted or confined.

A sanction of another player, or an unknown one, returns the same
not-found error. Staff identities and notes never reach the player.

| Limit | Value |
| --- | --- |
| Pending appeals per sanction | One |
| Appeals per sanction | Three (`MAX_APPEALS`) |
| New appeal after a decision | Fourteen days later (`COOLDOWN`) |
| Statement and response | 1,024 plain-text characters |
| Lifted sanction | Not appealable |

Filing appends an `appeal_filed` event to the sanction's case and reopens
it. A sanction issued without a report gets a case with the sanction's
case ID on its first appeal. If an issuer still holds the claim, the claim
is released.

## Decide an appeal

| Operation | Grant | Effect |
| --- | --- | --- |
| `moderation.appeal.list` | `moderation.read` | Newest appeals, optionally only pending ones |
| `moderation.appeal.get` | `moderation.read` | Statement, excluded issuers and verdict |
| `moderation.case.claim` | `moderation.read` | Claim the appeal's case |
| `moderation.appeal.decide` | `moderation.sanction` | Uphold, reduce or lift after a staff-confirmed plan |
| `moderation.appeal.file` | Linked player's `social.write` | File an appeal |
| `moderation.appeal.mine` | Linked player's `social.read` | Own sanctions, appeal status and reasoned outcomes |

Decide with the appeal `id`, the case `expected_revision`, an `outcome`
(`uphold`, `lift` or `{"reduce": {"duration_seconds": ...}}`, counted from the
confirmation, or `expires_at` for a fixed end), a staff `reason`
and a player-facing `response`. The requester must hold the claim on the
case and have authority to change the sanction under the network policy,
even to uphold it. A permanent restriction needs `moderation.permanent`
for both parties when it is reduced or lifted.

Separation of duties: the issuance's requester and confirming staff member
are excluded from claiming the case, proposing the decision and confirming
it, whatever their role. The registry refuses an excluded reviewer before
apply and the model checks both parties again in the transaction. Every
sanction has a human confirmer, including one proposed by an agent or an
automation, so those parties are excluded the same way. A future
automation that issues without a human confirmer would record its own
service account, which is excluded and can never decide.

An owner may take back a decision of their own
([Staff directory](cases.md#staff-directory)), but not while an appeal against
it is pending. To lift a contested sanction, another moderator must decide
the appeal. If an earlier cleanup deleted the case, nobody can claim it.
Independent staff can then use `sanction.revoke` with the usual grants.
This lifts the sanction without recording an appeal verdict.

A reduction or lift is an ordinary `sanction.reduce` or `sanction.revoke`
decision in the same transaction. It appends to the sanction history and
the network journal, so every proxy applies it from its edge cache: a
lifted mute lets the open session chat again without reconnecting and a
lifted ban admits the player on their next join. An
uphold leaves the sanction unchanged. The decision appends
`appeal_decided` to the case. Only the last pending appeal closes the case.
Anyone excluded by any pending appeal cannot claim the case or take it
over. If an earlier version closed the case too soon, an independent
moderator can claim it by ID while the records still exist.
The registry audits filing
and decision with hashed appeal references and the confirming reviewer;
the in-game writer commits its audit row with the appeal.

## Retention and erasure

The [appeal privacy owner](../../crates/atoll-moderation/src/appeals/privacy.rs)
is registered as the `appeals` source of the
[privacy registry](../../crates/atoll-auth/src/privacy/appeals.rs).

| Record | Kept | Then |
| --- | --- | --- |
| Pending appeal | Until decision or appellant erasure | Closed by a decision or settled by erasure |
| Decided appeal with statement and response | `audit` days from the decision | Deleted with its index entry |

Routine cleanup keeps the sanction while the appeal can still be decided
and through the retention period for its verdict. A separate revocation
leaves no restriction to review. The revoked sanction follows its ordinary
retention period even if the appeal still shows as pending. The appeal
record follows the rules above.

Erasing an appellant settles any pending appeal and closes its case in the
same transaction. This leaves enforcement unchanged. The appeal and index
entry are removed unless a hold protects them. A protected appeal records
the settlement time without a staff verdict. Erasing a staff account replaces
its attribution in decided appeals. An export
lists the player's own statements and outcomes, and only the role and date
for staff. It omits free-form replies and expired decisions, even before a
sweep. The case timeline keeps only appeal IDs, outcomes and the deciding
account, which follow [case retention](cases.md#retention-and-erasure).

Filing receipts keep only the appeal ID. A retry reads the player's own
pending appeal again. Once decided, the result is available through
`moderation.appeal.mine` for the rest of the retention period.
