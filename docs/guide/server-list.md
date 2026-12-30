# Add a name and picture to the server list

Friends will see your two lines of text and a small picture when Minecraft
checks your server address.

**You need** an **Administrator** or **Owner** account to publish directly.
For a picture, use a PNG up to 16 MiB.

1. Open **Settings** → **Joining** in Studio.
2. Under **In the server list**, choose **Add a name and a picture**.
   For an existing entry, choose **Change name and picture**.
3. Fill in **Name**. You can add a **Second line**.
4. Select **Choose a PNG picture** if you want an icon. Studio crops it to a
   square and scales it to 64 × 64 pixels.
5. Check the preview and any warning about restarting servers.
6. Choose **Show it to players** if offered. Studio checks and publishes this
   entry separately from other unfinished changes.

**It worked if you see “Players see this now.”** Refresh the multiplayer list
in Minecraft to check both lines. If the network is closed or offline, check
again when it opens.

## If Studio asks for a review

- **Ask for approval** sends the change to a reviewer. This happens if you
  can't publish or the destination requires approval.
- **Check it and open the review** takes you to the final confirmation for a
  live destination. Follow **Open the review** to finish publishing.

If publication stops after Studio saves a draft, the draft can stay open.
Choose **Look at it** beside the unfinished change to check what was saved
before you try again.

## What else you can change

You can set colours, more languages, the text while the network is closed and
live values such as `<online:int>` in **Content**, in the entry of the type
`atoll.server_list`. If the lines have colours or languages, this page changes
only the picture and links to the entry for the rest.

If someone adds formatting or translations while you're typing, Studio
shows your unsaved lines separately. Copy them into **Content** before
discarding them or reloading the page.

If your network has only an older entry of the type `atoll.motd`, the first
change here makes a new one with the same lines. The old one stays published,
but players do not see it any more.

## What happens to players who are online

Lobbies take the change while people play. The very first publication of a
network starts its lobby again, and servers with a map or a match are replaced,
as with other content. The page says so before you press the button.

## Next

- [Choose who can join](who-can-join.md) explains the message during maintenance.
- [Go back to an earlier version](content-versions.md) restores a previous entry.
