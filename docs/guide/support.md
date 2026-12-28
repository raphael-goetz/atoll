# Answer players who need help

Players write to your team with `/support` in the game, and you answer them in
Studio. At the end, you can answer and close such a conversation. You need the
role **Support** in the network. There is nothing to set up.

## Let somebody answer players

You need the role **Owner**. An **Administrator** sees the role in the list, but
cannot give it.

1. Open **Settings**, then **Team**.
2. In the menu of their row, choose **Manage access**.
3. Choose **Support**. Under **Where**, choose **All networks** if you have only
   one. Then choose **Give role**.

If Studio asks this person for a network, see [Your role is for one
network](moderation.md#your-role-is-for-one-network).

| Role | Can do |
| --- | --- |
| Support | Read, answer, solve and close conversations, read and write notes |
| Moderator, Administrator | Read conversations and give them to somebody. They cannot answer or read notes. |
| Owner | All of this |

A moderator who also answers players needs both roles.

## Answer a player

1. Open **Players**, then **Inbox**. Under **Open**, the player who has waited
   longest comes first.
2. Choose a conversation and write your answer.
3. Choose **Send**. The conversation is now yours, so nobody else answers at
   the same time.
4. When the problem is gone, choose **Solved**.

To keep a conversation for yourself before you answer, choose **Claim**. Your
own ones are under **Mine**, ended ones under **Done**.

An answer is `Queued` until the player sees it, then `Delivered`. It is `Read`
when the player writes again. If the player is offline, they get it when they
join the next time.

**More actions** has the rest:

- **Release** lets a colleague take the conversation.
- **Hand over** gives it to one person. You need the role **Moderator**,
  **Administrator** or **Owner**. As **Owner** or **Administrator** you choose a
  name. A **Moderator** needs the account ID, which an administrator finds with
  `account.list` in the **Developer console**.
- **Wait for the player** and **Wait for staff** say whose turn it is.
- **Escalate** asks somebody with more rights.
- **Close** ends it without a solution.

## Leave a note for the team

Write it under **Add a note for the team**. Players never see it.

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
- An answer can have 1,024 characters, a note 2,000. Both are one line of plain
  text, without pictures or files.
- A player can send one message every 3 seconds and 20 in 10 minutes.
- You cannot block one player from support.
- Banned players cannot reach support.
- Players get no message when you solve or close their conversation.
- Messages are deleted after 30 days, notes after 90 and ended conversations
  after 180, as are open ones in which nothing happens. You can [change
  this](privacy-requests.md#choose-how-long-atoll-keeps-records).

[Support conversations](../architecture/support.md) has the states, the
operations for programs and what happens after a crash.
