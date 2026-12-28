# Answer a privacy request

At the end, a player has a copy of their data, or Atoll has erased it. The
simplest way is to do this as **Owner**. Another person needs two roles for the
network: **Privacy**, and **Support** or **Moderator** to open the players. With
these roles a person can export. Only an **Owner** can erase. If Studio asks
this person for a network, see [Your role is for one
network](invite-helpers.md#your-role-is-for-one-network).

First make sure that the request comes from the person who plays this character.

## Give a player their data

1. In Studio, open **Players** and choose the player.
2. Open **Personal data**.
3. Choose the reason, then **Export**.
4. Read what will happen and confirm.
5. Keep this page open until you have the file. If you close it, you have to
   export again. Wait until it shows **Download archive**.
6. Choose **Download archive** and send the file to the player in a safe way.

Only you can download the archive, and only for 24 hours if you did not change
that time.

## Erase a player's data

You cannot undo this. The player is disconnected.

1. In Studio, open **Players** and choose the player.
2. Open **Personal data**.
3. Choose the reason, then **Erase**.
4. Read what will happen and confirm.
5. Wait until the page says `Erasure finished.`

**Older backups still hold the data, normally for up to 30 days. Tell the player
so.** The period is **Backups before erasure** in [Data
retention](#choose-how-long-atoll-keeps-records).

If it stays at 99 percent, a running server still holds the player's world data.
Open **Servers** and choose the server that the player used last. In its menu,
choose **Let players finish, then stop**. A new one starts by itself. The player
can join again when the erasure is done.

If the backup folder cannot be written, the erasure stops. A character that is
linked to the account of an **Owner** cannot be erased.

Atoll keeps what it needs to enforce a running ban, without the text that
names the player. If the player was an operator in the lobby, restart the lobby.

If your game servers run on other machines, [prepare those machines
first](../architecture/privacy.md#nodes-on-separate-hosts).

## Choose how long Atoll keeps records

You need the role **Owner**. The periods apply to all networks of this
installation.

1. Open **Settings**, **This installation**, then **Data retention**.
2. Look at **Eligible for cleanup**. It shows what the saved periods will
   delete next.
3. Change the periods and choose **Save periods**.
4. Compare the old and new periods, then confirm.

A shorter period can delete records for good within a minute. For private
messages, 0 means that Atoll keeps none. A higher number later does not bring
them back: somebody has to [switch them on for the
channel](../architecture/privacy.md#chat-history) again.

## Review what is kept for a reason

A hold protects a record from being deleted, for example during an open case.
**Retention holds** on the same page lists them, the next review first.

- To keep a record longer, choose the reason and a date within one year, then
  **Review renewal**.
- To let it go, choose **Review release**. End a running ban first.

[Player privacy and audit retention](../architecture/privacy.md) lists every
kind of data that Atoll keeps, and the operations for programs.
