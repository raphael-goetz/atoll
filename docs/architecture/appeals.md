# Appeals

Step 85 lets a sanctioned player contest a decision. The
[appeal model](../../crates/atoll-moderation/src/appeals.rs) reuses the
[case](cases.md) of the sanction, its claim and revision rules, the
[sanction decisions](../../crates/atoll-moderation/README.md#make-and-review-a-decision)
for any change and the privacy registry. It covers
[MD-028, MD-030 and MD-031](../requirements/moderation.md#reports-cases-and-appeals).

## File an appeal

- In `atoll up` an owner can [let banned players appeal](../guide/ban-appeals.md).
  The online proxy gives the verified subject of an active ban a code on
  disconnect. Anyone holding it can ask for review of that one ban. The
  Inbox marks the source as `code` because possession cannot identify the
  person who typed the statement.
- A linked session can call `moderation.appeal.mine` to see the player's
  sanctions and outcomes and `moderation.appeal.file` to appeal. Only
  Rust integrations can create such a session through
  [`Authenticator::linked_session`](../../crates/atoll-auth/src/players/links.rs).
  The public form grants no session and cannot call these operations.
- In game, `/appeal <reason>`, `/appeal <sanction> <reason>` and
  `/appeal status` run [before the sanction gate](../../crates/atoll-proxy/README.md#appeals-in-game),
  so they work while muted or confined.

Game and linked sessions get the same error for another player's sanction
and an unknown one. None of the player views include staff IDs or notes.

| Limit | Value |
| --- | --- |
| Pending appeals per sanction | One |
| Public code | One filing on a previously unappealed ban, plus one explicit invitation |
| Game and linked sessions | Three (`MAX_APPEALS`), at least fourteen days after a decision (`COOLDOWN`). Once filed by code, any follow-up must use the code. |
| Statement | 1,000 characters with a code, 1,024 in game or linked |
| Response | 1,024 plain-text characters |
| Lifted sanction | Not appealable |

Filing appends an `appeal_filed` event to the sanction's case and reopens
it. A sanction issued without a report gets a case with the sanction's
case ID on its first appeal. If an issuer still holds the claim, the claim
is released.

## Public page and trust boundary

The [host](../../crates/atoll/src/up/appeals.rs) requires both
`--listen-appeals` and `--appeal-origin`. Only the single-installation
online host connects this listener to the proxy. Its dedicated loopback
socket serves GET and POST on exactly `/appeal`. A trusted local TLS proxy
must preserve Host and Origin and overwrite X-Real-IP with the connecting
client's address. A machine shared with untrusted local processes needs
additional isolation. The limits reset on restart. The TLS proxy must
bound connections and slow headers and keep sensitive bodies out of logs.

The [issuer](../../crates/atoll-moderation/src/appeals/web.rs) derives a
repeatable code with keyed BLAKE3 over a purpose label, the network, the
sanction and a fresh random nonce. A dedicated key comes from the
installation identity outside the database. A second purpose label
separates the keyed lookup hash. Issuance inserts both indexes in one
transaction and refuses to replace a collision. Reconnecting with the same
installation identity reproduces the same code. Protect the identity and
store together as sensitive data. Losing the key prevents reissuing an
existing code.

The page uses English or German according to the browser. The public
hostname identifies the network. The page reads the current end in UTC,
the localized explanation and the latest code filing's state or answer.
It omits the original statement. Only the player-facing fields should
contain text safe for a code holder. The software cannot remove names a
moderator puts into the public explanation or answer.

### What a stranger can do

The checks below are in the [host tests](../../crates/atoll/src/up/appeals/tests.rs),
[moderation tests](../../crates/atoll-moderation/tests/all/appeals.rs) and
[proxy tests](../../crates/atoll-proxy/src/sanctions/refusal.rs).

| Attempt | Boundary and regression check |
| --- | --- |
| Guess codes or vary addresses | Twelve symbols from 26 choices give over 56 bits. One rolling minute allows 10 POSTs per IPv4 or IPv6 /64 and 120 overall, separately 30 and 300 GETs. Mapped IPv4 shares its budget. The queues are bounded. See `a_single_address_cannot_exhaust_the_shared_window_or_evade_it_with_ipv6`. A distributed flood can still deny service. |
| Get a code for someone else | Only the final refusal for the verified subject of a current ban can issue one. A shared IP or a cached identity alone is insufficient. See `only_the_verified_banned_player_gets_instructions_and_only_at_disconnect`. |
| Fill the Inbox or replay a POST | The writer verifies current terms, filing count and invitation number again. It commits the case, appeal, counter, notification, redacted audit and private event together. A replay cannot spend a later invitation. See `rejected_or_rolled_back_posts_leave_no_case_or_filing_and_a_race_has_one_winner` and `a_reviewed_retry_is_single_use_and_a_lift_leaves_only_a_short_receipt`. |
| Store junk or insert markup | The body is limited to 12 KiB and five seconds. Reject unexpected or repeated fields, empty or overlong text and control or formatting characters. Normalize line breaks and escape all dynamic HTML. See `the_code_reaches_one_ban_one_inbox_entry_and_only_the_public_answer` and the rollback test above. |
| Post from another site | Require one exact Origin and Host, a form body, and same-origin fetch metadata when present. No cookies or CORS. A direct client can supply headers but still needs a code. See `require_one_trusted_peer_and_our_exact_origin_before_accepting_a_body`. |
| Frame the page or reach Studio | CSP forbids frames and scripts and restricts forms to the same origin. The page also sends DENY, no-store and a same-origin referrer policy. The router has no management endpoints or asset routes. See `the_only_page_is_a_scriptless_localized_form_that_cannot_be_framed`. |
| Find out whether a name is banned, or compare miss times | No player lookup, query strings or code prefixes. Hash the whole attempt before an indexed search. Malformed forms, misses and expired codes use the same error page. A 150 ms minimum after reading the form reduces timing differences without guaranteeing constant time under load. See `misses_and_name_probes_share_one_response_and_time_floor_without_writes`. |
| Keep or share a working code | A holder can consume a filing and see its answer. The code grants no other ban, staff data or player session. Natural expiry ends access, even if the team takes the ban back later. A lift before that immediately removes the reason and filing rights and leaves an end notice and any lift reply for 24 hours. See `only_a_current_direct_ban_gets_a_stable_code_across_restart`, `taking_back_an_ended_ban_does_not_revive_its_code` and the receipt test above. |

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

On the first code filing only, a reviewer keeping or shortening the ban
may include `allow_another: true` in the same plan, as long as the ban has
not ended. Both planning and confirmation check that permission. The default is false. The built-in
Moderator has the read and sanction grants. The Owner has the permanent
grant. No anonymous role or general public operation is added.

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
| Rate window | IP or IPv6 prefix and arrival time in memory for 60 seconds | Removed on use or the next minute's cleanup, lost on restart |
| Ban code | Nonce, keyed hash, filing count and reverse index until expiry or end of lift receipt | Both indexes removed on the next sanctions sweep or on erasure, even under a hold |
| Pending appeal | Until decision or appellant erasure | Closed by a decision or settled by erasure |
| Decided appeal with statement and response | `audit` days from the decision | Deleted with its index entry |
| How a deleted appeal was sent: in the game, from a linked session or by code | As long as its sanction | Deleted with the sanction |

Routine cleanup keeps the sanction while the appeal can still be decided
and through the retention period for its verdict. A separate revocation
leaves no restriction to review. The revoked sanction follows its ordinary
retention period even if the appeal still shows as pending. The appeal
record follows the rules above.

Erasing an appellant settles any pending appeal and closes its case in the
same transaction. This leaves enforcement unchanged. The appeal and index
entry are removed unless a hold protects them. Erasure revokes the old
code even when the ban must remain in force. A later verified refusal can
issue a fresh code. It shows the ban, but cannot file again if the ban was
appealed before. A protected appeal records
the settlement time without a staff verdict. Erasing a staff account replaces
its attribution in decided appeals. An export
lists the player's own statements and outcomes, and only the role and date
for staff. It omits free-form replies and expired decisions, even before a
sweep. The case timeline keeps appeal and sanction IDs, channel, outcomes and the deciding
account, which follow [case retention](cases.md#retention-and-erasure).

Code material is never exported. The public form does not log the code,
address or text. Successful filings use the anonymous audit label
`ban-code` and a hashed appeal reference. Expiring a decided appeal also
removes its reply and invitation. What remains cannot grant another
filing, even through a linked session. See
`a_sweep_does_not_grant_another_filing_and_erasure_revokes_the_code`,
`a_new_code_after_an_erasure_does_not_grant_another_filing` and
the [privacy callback test](../../crates/atoll-auth/src/privacy/sanctions.rs)
`a_held_ban_neither_exports_nor_preserves_a_players_erased_code`.

Linked filing receipts keep only the appeal ID. A retry reads the player's own
pending appeal again. Once decided, the result is available through
`moderation.appeal.mine` for the rest of the retention period.
