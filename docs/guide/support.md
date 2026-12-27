# Live support

Players write to your team with `/support` in the game. Staff answer in
Studio under **Players → Inbox**. Each player has one private conversation per
network. It survives server changes, disconnects and restarts.

## Give people access

Support needs no setup. Assign a role in the network with `role.assign`:

| Role | Can do |
| --- | --- |
| `supporter` | Read, claim, answer, set who is waited for, resolve, close, reopen, escalate their own, read and write staff notes |
| `moderator`, `admin` | Read, assign to a supporter, escalate any conversation. No answers and no notes |
| owner | All of this |

A moderator who also answers players gets the role `supporter` as well. The two
together can act on conversations of others.

The grants behind this are `support.read`, `support.respond`,
`support.notes` and `support.assign`.

## What players do

| Command | Effect |
| --- | --- |
| `/support <message>` | Starts or continues the conversation |
| `/support` | Shows its state and the last messages |

A reply appears as a private line that starts with `[Support]`. A click on
`[Reply]` puts `/support` into the chat field. The fixed texts follow the
player's client language in English and German. Messages never enter public
chat or the chat evidence. Muted players can use the command.

If a reply was sent while the connection was breaking, the player may have
missed it. The next login then shows one line that points to `/support`. If
more is unread than fits, `/support` starts at the oldest unread reply and says
that there is more.

The proxy answers `/support` itself. A command of the same name on one of your
servers is never reached.

## Answer a player

1. Open **Players → Inbox**. **Open** puts the longest waits first.
   Choose **Mine** for your assignments or **Done** for ended conversations.
2. Select a conversation and write a reply. **Send** claims an unassigned
   conversation and sends the reply. If somebody else takes it first, the
   reply stays in the field. **Claim** reserves it without sending a reply.
3. A reply is `Queued` until the player's proxy shows it, then `Delivered`,
   and `Read` once the player responds.
4. Choose **Solved** after answering. **More actions** includes **Hand over**
   and **Close** when you can use them.

If the player is offline, the answer waits and is shown at the next login, in
order. After 14 days an ended conversation no longer reopens on its own.
Before that the player's next message reopens it only while it is still stored. Staff can reopen any
ended conversation that is still stored, unless the player has a newer one.

A player with 30 messages in a row without a reply cannot write more. Closing or
resolving the conversation does not change that, and `/support` tells the player.
To let them write again, reopen the conversation if it has ended, claim it and
answer. Otherwise they can start a new one 14 days after the end or after earlier deletion.

A conversation stays with an owner who loses the role or whose account is
disabled. It is visible under **Open**, and someone with `support.assign`
can give it to a colleague.

Choose **Add a note for the team** to leave a private note. Players never see
these notes. A privacy export includes the player's own unexpired messages and omits
staff replies and notes.

Only a person in a staff session can answer, or read and write staff notes. API
tokens, MCP clients and the assistant are refused. With `support.read` they can
list conversations and read states, but the message text is withheld from them.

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

Studio only offers the actions that your account can use now. The operations
are `support.list`, `support.get`, `support.claim`, `support.assign`,
`support.release`, `support.wait`, `support.escalate`, `support.resolve`,
`support.close`, `support.reopen`, `support.reply`, `support.note.add` and
`support.note.list`. Players have `support.send` and `support.mine`.

## Limits

| Limit | Value |
| --- | --- |
| Conversations | One per player and network at a time |
| Player message | 512 characters, one line of plain text without `§` or text direction characters. The game's chat field holds about 250 characters, `/support` included, so the 512 apply to other ways in |
| Player pace | One message in 3 seconds, 20 in 10 minutes, 30 in a row without a staff reply, see [above](#answer-a-player) |
| Limit for the whole network | None. The inbox reads every stored conversation for each list and after each change |
| `/support` with or without text | 10 times a minute in one game session |
| Blocking a player | Not possible. Staff cannot shut one player out of support. The limits of one player are the only protection |
| Staff reply | 1024 characters, one line of plain text |
| Staff note | 2000 characters, one line of plain text |
| Reopening by the player | Within 14 days after the end, while still stored |
| Deletion of an ended conversation | `support` days after the end, 180 by default |
| Deletion of an open conversation | `support` days without any message, note or change of state |
| Player messages and staff replies | `messages` days from writing, 30 by default |
| Private staff notes | `staff_notes` days from writing, 90 by default |
| Banned players | Cannot reach support: no web session for players exists yet, see [appeals](../architecture/appeals.md#file-an-appeal) |
| Notice when staff close, resolve or reopen | None. The player sees the state with `/support` |
| Delivery after a login or server change | Up to about two seconds later |
| Crash of a proxy or of the control plane while a reply is shown | The player can see that line twice. The conversation holds it once |
| Connection that breaks while a reply is shown | The reply can count as delivered although the player did not see it. The next login points to `/support`, which shows it |
| Assigning in Studio | By account ID, not by name |
| Not available | Attachments, Discord relay of messages, reward corrections from a conversation |

Change these periods in the [retention policy](../architecture/privacy.md#configure-and-enforce-retention).
Deleting the conversation removes any remaining messages and notes. A hold
delays deletion. Messages that expired before delivery leave the queue. The
conversation keeps empty sequence slots and retry keys until deletion so a
repeated send cannot put expired text back.
