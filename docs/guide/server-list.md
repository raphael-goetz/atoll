# Name and picture in the server list

At the end, players see your own name and picture when they add your address in
Minecraft. You need the role **Administrator** or **Owner**, and a PNG picture
if you want one.

1. In Studio, open **Settings**, then **Joining**. Under **In the server list**
   you see your network as the game shows it now.
2. Choose **Add a name and a picture**. If there is an entry already, the button
   says **Change name and picture**.
3. Type a name and a second line. **Choose a picture** takes a PNG of less than
   16 MiB. Studio cuts it to a square and makes it 64 by 64 pixels.
4. Choose **Show it to players**. Studio checks the entry, publishes it to `dev`
   and waits until players see it.

The page then says **Players see this now.** Unfinished changes of your other
content stay where they are.

If you may not publish, or if `dev` needs approvals, the button says **Ask for
approval**, and the result leads to the review.

## What else you can change

You can set colours, more languages, the text while the network is closed and
live values such as `<online:int>` in **Content**, in the entry of the type
`atoll.server_list`. If the lines have colours or languages, this page changes
only the picture and links to the entry for the rest.

If your network has only an older entry of the type `atoll.motd`, the first
change here makes a new one with the same lines. The old one stays published,
but players do not see it any more.

## What happens to players who are online

Lobbies take the change while people play. The very first publication of a
network starts its lobby again, and servers with a map or a match are replaced,
as with other content. The page says so before you press the button.
