# Answer players who need help

You'll reply privately to a player who used `/support` in Minecraft,
check whether the message arrived and mark the conversation as solved.

**You need** the **Support** role on the network or an **Owner** account.
Players can ask for help even while muted.

## Let somebody answer players

Ask an **Owner** to give your helper the **Support** role.

- For someone new, [send an invitation](invite-helpers.md#invite-somebody).
  Find **Support** under **More roles**.
- If they already have a sign-in, [add the role](invite-helpers.md#change-what-somebody-may-do).

If you help on several networks, choose one in the header.

| Role | Can do |
| --- | --- |
| Support | Read, answer, solve and close conversations, read and write notes |
| Moderator, Administrator | Read conversations and give them to somebody. They cannot answer or read notes. |
| Owner | All of this |

A moderator who also answers players needs both roles.

## Answer a player

1. Open **Players** → **Inbox**. Under **Open**, the player who has
   waited longest comes first.
2. Choose a conversation.
3. Write your answer in **Reply**.
4. Choose **Send**. This assigns the conversation to you.
5. When the problem is fixed, choose **Solved**.

**It worked if your reply shows Delivered or Read.** Delivered means the
player's game received it. Read means they used `/support` or wrote
again. If the player is offline, the reply stays Queued until they rejoin.

If more than 50 messages arrived between updates, Studio shows the
latest 50. Choose **Load older** to read earlier messages again.

Look under **Mine** for your conversations and **Done** for ended ones.
To take a conversation before answering, choose **More actions** →
**I’ll take it**. This option is hidden when you work alone.

Send or clear your reply before changing filters. If you open another
inbox item with an unfinished reply, choose **Cancel** to keep writing.
Unsent replies stay in this tab only. Reloading or signing out loses them.

## Work with your team

Under **More actions**, **Release** lets a colleague take over.
**Wait for the player** and **Wait for the team** show whose turn it is.
**Close** ends the conversation without a solution. **Escalate** removes
the assignment. Someone with permission to assign conversations needs
to take it or pass it on. Tell them directly.

To assign it as a **Moderator**, **Administrator** or **Owner**, follow
these steps.

1. Choose **More actions** → **Hand over**.
2. Under **Staff member**, choose who should take over. If you can reply,
   choose **You** to take over yourself. The current responder stays off
   the list. New helpers need to choose their own password first.
3. Choose **Review handover**.
4. Check the name and choose **Hand over**.

If a name looks like an email address or matches the sign-in name, Studio
shows **Staff member**. A short code distinguishes people with the same
name. If you are unsure who to choose, ask the person who invited them.

## Leave a note for the team

1. Write under **Add a note for the team**.
2. Choose **Save note for staff**. Players never see the note.

## What players see

| They type | They get |
| --- | --- |
| `/support I lost my items` | A new conversation, or one more message in the open one |
| `/support` | The state and the last messages |

Your answer appears as a private line that starts with `[Support]`. Nobody else
sees it. Players who are muted can use `/support` too. The fixed texts are in
English or German, as in the player's game.

## Open a conversation again

If the player writes within 14 days after the end, the conversation opens again
by itself. You can open any ended one with **Reopen**, unless the player has a
newer one.

If a player has sent 30 messages without an answer, they cannot write more. To
let them write, open the conversation again if it has ended, claim it and
answer.

## Limits

- A player has one conversation per network at a time.
- An answer can have 1,024 characters, a note 2,000. Use plain text
  without pictures or files.
- A player can send one message every 3 seconds and 20 in 10 minutes.
- You cannot block one player from support.
- Banned players cannot reach support.
- Players get no message when you solve or close their conversation.
- Messages are deleted after 30 days, notes after 90 and ended conversations
  after 180, as are open ones in which nothing happens. You can [change
  this](privacy-requests.md#choose-how-long-atoll-keeps-records).

[Support conversations](../architecture/support.md) has the states, the
operations for programs and what happens after a crash.

## Next

- [Moderate chat and players](moderation.md) explains reports and appeals.
- [See when people play](trends.md) shows how long players wait for help.
