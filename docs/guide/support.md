# Live support

Players write to your team with `/support` in the game. Staff answer in
Studio on the **Support** page. Each player has one private conversation per
network. It survives server changes, disconnects and restarts.

## Give people access

Support needs no setup. Assign a role in the network with `role.assign`:

| Role | Can do |
| --- | --- |
| `supporter` | Read, claim, answer, set who is waited for, resolve, close, reopen, write staff notes |
| `moderator`, `admin`, owner | The same, and assign, escalate, and act on conversations of others |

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
chat or the chat evidence. Muted and confined players can use the command.

## Answer a player

1. Open **Support** and choose a conversation. Players who wait for an answer
   come first. The filter shows yours, the unassigned ones, those that wait
   for staff, or the ended ones.
2. Press **Claim**. If a colleague was faster, Studio names their account.
3. Write the answer. Below it you see `Queued` until the player's proxy has
   shown it, then `Delivered`, and `Read` once the player reacted.
4. Press **Resolve** when it is solved or **Close** to end it.

If the player is offline, the answer waits and is shown at the next login, in
order. After 14 days an ended conversation no longer reopens on its own.
Before that the player's next message opens it again. Staff can reopen any
ended conversation that is still stored, unless the player has a newer one.

**Staff notes** have their own panel with a dashed border. Players never see
them, and an export of the player's data does not contain them.

Only a person can answer. API tokens, MCP clients and the assistant are
refused.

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
| Player message | 512 characters, one line of plain text |
| Player pace | One message in 3 seconds, 20 in 10 minutes |
| Staff reply | 1024 characters, one line of plain text |
| Staff note | 2000 characters, one line of plain text |
| Reopening by the player | Within 14 days after the end |
| Deletion | 180 days after the end, with messages and notes. The retention policy does not change this |
| Banned players | Cannot write yet. The operations exist, but no route creates the web session they need, see [appeals](../architecture/appeals.md#file-an-appeal) |
| Notice when staff close, resolve or reopen | None. The player sees the state with `/support` |
| Delivery after a login or server change | Up to about two seconds later |
| Crash of a proxy or of the control plane while a reply is shown | The player can see that line twice. The conversation holds it once |
| Connection that breaks while a reply is shown | The reply can count as delivered although the player did not see it. `/support` still shows it |
| Assigning in Studio | By account ID, not by name |
| Not available | Attachments, Discord relay of messages, reward corrections from a conversation |
