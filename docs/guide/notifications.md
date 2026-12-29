# Get notifications in Discord

Your team will get a Discord message when a player files a report or
appeal. You can also send news about content updates.

**You need** the **Administrator** or **Owner** role on the network and
permission to manage webhooks in the Discord channel. A webhook is a
private address that lets Atoll post there.

## Send messages to a channel

1. In the Discord channel settings, open **Integrations** → **Webhooks**.
2. Create a webhook and copy its address. Keep it private. Anyone with
   this address can post in your channel.
3. In Studio, open **Settings** → **Connections** → **Discord and webhooks**.
4. Choose **New destination**.
5. Enter the channel name under **Destination name**.
6. Paste the full HTTPS address into **Webhook address**. It must have
   no query string (the part starting with `?`).
7. Set **Message format** to **Discord message**.
8. Select **New report** and **Appeal filed**. Add **Content published**
   if you want release messages too.
9. Choose **Save destination**.
10. Check the channel and events, then choose **Add destination**.
11. Choose **Done**. Studio shows a signing secret once. Discord does
    not need it.

**It worked if the next report appears in Discord as “New moderation case”.**
Reports include a priority and short reference. Appeals include a
reference. A content release names the destination. Messages omit
player names, reasons and chat.

If your Studio has its own `https://` address, a message can also link to the
report. A Studio that you open through a tunnel has none. Set the address as
`studio_url` with the operation `webhook.update`, as in
[Configure a destination](../architecture/webhooks.md#configure-a-destination).

## If no message arrives

1. Open **Discord and webhooks** again.
2. Read **Last failed deliveries**. It says what went wrong.
3. For a wrong address, open **Edit destination**.
4. Paste the new address in **Replace webhook address**.
5. Choose **Save destination** → **Update destination**.
6. If delivery paused after repeated failures, choose **Resume notifications**.
7. Check that the event is still selected before choosing **Send again**.

If Discord is unavailable, you can still open the report in **Players** →
**Inbox**.

## Stop the messages

Choose **Turn off notifications** at the destination.

## Send to another program

Choose **Signed Atoll notification** as the message format. Save the signing
secret before you choose **Done**. Your program needs it to check each message.
[Webhook delivery](../architecture/webhooks.md) describes the format and the
operations.

## Next

- [Moderate chat and players](moderation.md) explains how to act on a report.
- [Link accounts](discord.md) lets players connect their characters to Discord.
