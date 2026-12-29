# Support conversations

Each player has one private conversation with the staff of a network. It
survives server changes, disconnects and restarts. The
[support guide](../guide/support.md) says how staff use it in Studio.

## Who may do what

| Grant | Roles | Allows |
| --- | --- | --- |
| `support.read` | supporter, moderator, admin | List and read conversations |
| `support.respond` | supporter | Claim, answer, set who is waited for, resolve, close, reopen, escalate their own |
| `support.notes` | supporter | Read and write staff notes |
| `support.assign` | moderator, admin | Assign to a supporter, escalate any conversation |

The owner holds all of them. Supporter and moderator together can act on the
conversations of others.

Only a person in a staff session can answer, or read and write staff notes. API
tokens, MCP clients and the assistant are refused. With `support.read` they can
list conversations and read states, but the message text is withheld from them.

A conversation stays with an owner who loses the role or whose account is
disabled. It is visible under **Open**, and someone with `support.assign` can
give it to a colleague.

In one network, a staff session with `support.assign` can read
`support.responders`. It lists the account reference and display name of
each active colleague who can read and answer conversations there and has
finished choosing a password. Studio excludes the current responder.

## States

| State | Meaning | Next |
| --- | --- | --- |
| Unassigned | Nobody owns it | Claim, assign, escalate, close |
| Assigned | Owned, not answered yet | Reply, wait, assign, release, escalate, resolve, close |
| Waiting for the player | Staff answered | The same |
| Waiting for staff | The player wrote | The same |
| Escalated | Needs someone who may assign | Claim, assign, close |
| Resolved | Solved | Close, reopen |
| Closed | Ended | Reopen |

Studio only offers the actions that the account can use now. The operations
are `support.list`, `support.get`, `support.claim`, `support.responders`,
`support.assign`, `support.release`, `support.wait`, `support.escalate`, `support.resolve`,
`support.close`, `support.reopen`, `support.reply`, `support.note.add` and
`support.note.list`. Players have `support.send` and `support.mine`.

Every player message and staff reply advances the conversation revision,
even when the state stays the same. Refresh before resolving a conversation
if someone has written since you opened it.

## Delivery

The proxy answers `/support` itself. A command of the same name on a game
server is never reached. Messages never enter public chat or the chat evidence.
A click on `[Reply]` puts `/support` into the chat field.

For player messages, `Delivered` covers the transcript through the newest
message fetched by a staff session with `support.get`. Fetching only the
latest page can mark earlier messages delivered even if nobody fetched
them. Sending a reply no longer advances this marker. Older records can
include messages marked delivered by a reply alone.

A staff reply stays `Queued` until the player's proxy shows it. It then
counts as `Delivered` and becomes `Read` when the player opens the
conversation or answers. Offline players receive replies in order at the
next login. The proxy collects up to five replies at a time and may need
to scan past player messages and expired entries to find them.

| Case | What happens |
| --- | --- |
| After a login or server change | The reply appears up to about two seconds later |
| The connection breaks while a reply is shown | The reply can count as delivered although the player did not see it. The next login shows one line that points to `/support` |
| More is unread than fits | `/support` starts at the oldest unread reply and says that there is more |
| A proxy or the control plane crashes while a reply is shown | The player can see that line twice. The conversation holds it once |
| Two staff members send the first reply | The first one claims the conversation. The other reply stays in the field |

## Limits

| Limit | Value |
| --- | --- |
| Player message | 512 characters, one line of plain text without `§` or text direction characters. The game's chat field holds about 250 characters, `/support` included, so the 512 apply to other ways in |
| Player pace | One message in 3 seconds, 20 in 10 minutes, 30 in a row without a staff reply |
| `/support` with or without text | 10 times a minute in one game session |
| Whole network | None. The inbox reads every stored conversation for each list and after each change |
| Staff reply | 1,024 characters, one line of plain text |
| Staff note | 2,000 characters, one line of plain text |
| Reopening by the player | Within 14 days after the end, while still stored |

Closing or resolving a conversation does not reset the 30 messages in a row, and
`/support` tells the player. A staff reply does. Without one, the player can
start a new conversation 14 days after the end or after an earlier deletion.
Staff can reopen any ended conversation that is still stored, unless the player
has a newer one.

Not available: attachments, a relay of messages to Discord, reward corrections
from a conversation, and blocking one player. Banned players cannot reach
support, because no web session for players exists yet, see
[appeals](appeals.md#file-an-appeal).

## Retention

| What | Kept for |
| --- | --- |
| Ended conversation | `support` days after the end, 180 by default |
| Open conversation | `support` days without any message, note or change of state |
| Player messages and staff replies | `messages` days from writing, 30 by default |
| Staff notes | `staff_notes` days from writing, 90 by default |

Change these periods in the
[retention policy](privacy.md#configure-and-enforce-retention). Deleting the
conversation removes any remaining messages and notes. A hold delays deletion.
Messages that expired before delivery leave the queue. The conversation keeps
empty sequence slots and retry keys until deletion, so a repeated send cannot
put expired text back. A privacy export includes the player's own unexpired
messages and omits staff replies and notes.
