# Answer a privacy request

You'll get a private archive to send to a player or erase the data
Atoll can remove. Some evidence and older backups can remain.

**Only an Owner can erase personal data in Studio.** An Owner can also
export it. For export alone, **Privacy** plus **Support** or **Moderator**
lets someone open the player's details and make the archive. For a character
linked to a staff sign-in, privacy access must cover **All networks**.

First verify that the request comes from the person who plays the
character. Check the [network](invite-helpers.md#your-role-is-for-one-network)
and player before you continue.

## Give a player their data

1. In **Players**, choose the player.
2. Open **Personal data**.
3. Under **Reason**, select **Verified request from the player**.
4. Choose **Export**.
5. Check the details and choose **Export personal data**.
6. Keep the page open until you can choose **Download archive**.
7. Check your browser's downloads for `player-data.zip`.

**It worked if you have the ZIP file.** Send it privately to the
verified player. Only the requester can download it from Atoll, by
default for 24 hours. If Studio loses the progress update, choose
**Check progress**. Closing the page can mean starting a new export.

## Erase a player's data

> **Careful.** Erasure disconnects the player and cannot be undone. For
> a linked staff account it can also delete the sign-in, roles, access
> tokens and unfinished drafts across all networks. Owner accounts are
> protected.

If game servers run on other machines, [prepare those machines first](../architecture/privacy.md#nodes-on-separate-hosts).

1. In **Players**, choose the player.
2. Open **Personal data**.
3. Under **Reason**, select **Verified request from the player**.
4. Choose **Erase**.
5. Review the effects on every network before choosing **Erase personal data**.
6. Wait for the result. If Studio loses track, choose **Check progress**.

**It worked if Studio says “Erasure finished.”** The player can join
again. Tell them that older managed backups can still hold their data,
normally for up to 30 days after erasure. Check **Backups before erasure**
under [Data retention](#choose-how-long-atoll-keeps-records).

Atoll can keep evidence under a hold and the information needed to
enforce an active ban. If the player was a lobby operator, restart the
lobby.

## If erasure stops

- At 99%, a running server may still have the player's world open.
  Under **Servers**, find the server they used. When it is safe to
  stop, choose **Let players finish, then stop** from its menu.
- Check that Atoll can write to the backup folder.
- If the account is protected or your access covers only one network,
  check the account and permissions before trying again.

## Choose how long Atoll keeps records

Use an **Owner** account for **All networks**. The periods apply to the
whole installation.

1. Open **Settings**, **This installation**, then **Data retention**.
2. Look at **Eligible for cleanup**. It shows what the saved periods will
   delete next.
3. Change the periods.
4. Choose **Save periods**.
5. Compare the old and new values before choosing **Save retention periods**.

A shorter period can delete records for good within a minute. For private
messages, 0 means that Atoll keeps none. A higher number later does not bring
them back. Somebody has to [switch them on for the
channel](../architecture/privacy.md#chat-history) again.

## Review what is kept for a reason

A hold protects a record from being deleted, for example during an open case.
**Retention holds** on the same page lists them, the next review first.

- To keep a record longer, choose the reason and a date within one year, then
  **Review renewal** → **Renew hold**.
- To let it go, end any active ban first. Choose **Review release** → **Release hold**.

[Player privacy and audit retention](../architecture/privacy.md) lists every
kind of data that Atoll keeps, and the operations for programs.

## Next

- [Set up backups](backups.md) explains how older copies expire.
- [Restore a backup](restore.md) covers erasures after the backup date.
