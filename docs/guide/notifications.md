# Get notifications in Discord

At the end, a Discord channel tells your team about new reports, appeals and
published content. You need the role **Administrator** or **Owner** in the
network, and the right to manage webhooks in the Discord channel.

## Send messages to a channel

1. In Discord, open the settings of the channel, then **Integrations**, then
   **Webhooks**.
2. Create a webhook and copy its address. Keep it secret: whoever has it can
   write in your channel.
3. In Studio, open **Settings**, **Connections**, then **Discord and webhooks**.
4. Choose **New destination**.
5. Enter a name that your team knows, such as the name of the channel.
6. Paste the address into **Webhook address**.
7. Leave **Message format** on **Discord message**.
8. Choose what to send, for example **New report** and **Appeal filed**.
9. Choose **Save destination** and confirm.
10. Studio shows a signing secret once. Discord does not need it. Choose
    **Done**.

A message has the kind of event, how urgent it is and a short reference. It
never has names, reasons or chat.

If your Studio has its own `https://` address, a message can also link to the
report. A Studio that you open through a tunnel has none. Set the address as
`studio_url` with the operation `webhook.update`, as in
[Configure a destination](../architecture/webhooks.md#configure-a-destination).

## If no message arrives

1. Open **Discord and webhooks** again.
2. Read **Last failed deliveries**. It says what went wrong.
3. If the address is wrong, choose **Edit destination** and paste the new one.
4. Choose **Send again**.

After several failures Atoll pauses a destination. Choose **Resume
notifications** when the problem is gone.

If Discord does not answer, nothing is lost. The report is still in the
**Inbox**.

## Stop the messages

Choose **Turn off notifications** at the destination.

## Send to another program

Choose **Signed Atoll notification** as the message format. Save the signing
secret before you choose **Done**: your program needs it to check each message.
[Webhook delivery](../architecture/webhooks.md) describes the format and the
operations.
