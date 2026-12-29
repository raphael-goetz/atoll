# Invite somebody to help you

Your helper gets a Studio sign-in with just the roles you choose. Their
Minecraft account is separate.

**You need** the **Owner** role, or **Administrator** for **All networks**.
Studio offers only roles you can give in the chosen network. An Administrator
can give only rights they hold there. Ask an Owner for the other roles.

## Invite somebody

1. In Studio, open **Settings**, then **Team**.
2. Choose **Invite somebody**.
3. Enter their name. Check the sign-in name Studio suggests.
4. Choose **Next**.
5. If asked, choose where the role applies. Pick [a role](#what-each-role-may-do).
6. Choose **Next** to review the invitation.
7. Choose **Create the invitation**.
8. Choose **Copy the invitation**. Send it privately to this person alone.
9. Choose **Done**.

> **Careful.** The invitation contains a password. Studio shows it only
> once. It expires after 7 days and the helper must replace it at first sign-in.

**It worked if your helper can sign in, set their own password and open the
page they need.** If the connection dropped before you copied the invitation,
check **Team** for the sign-in before creating another one. You can issue
[a new password](#give-somebody-a-new-password) and add a missing role.

### Make the address work for them

An address starting with `http://127.0.0.1` points to the computer where
the browser runs. For a remote server, arrange [a tunnel to Studio](installation.md#open-studio)
before sending the invitation. Opening the game to friends does not open Studio.

Closing the game ports leaves tunnels and web servers connected to Studio.
Before a restore, close those routes and stop programs that use tokens.
Wait for the owner to [check restored access](restore.md#after-the-restore)
before reconnecting. Old passwords and withdrawn tokens can work again.

### Your role is for one network

Sign in at the Studio address. If you have access to one network, Studio
opens it. If you have several, choose a name in the header. Bookmark the
address to open that network again. If a network is missing, ask whoever
invited you to check your role under **Team**.

## What each role may do

Studio shows the roles you can give from the first three. Look under
**More roles** for the others you can give.

| Role | May do |
|---|---|
| **Moderator** | Handle reports and appeals, read the chat, kick, mute or ban players for up to 30 days |
| **Builder** | Change maps, upload pictures, models and sounds, give players custom items. Somebody else publishes the work |
| **Administrator** | Run servers and their consoles, maps and content. For all networks also invite people and make backups. No reports |
| **Support** | Answer players who ask for help |
| **Developer** | Start, change and stop servers, read their files, prepare content |
| **Viewer** | See how the network is doing |
| **Auditor** | See content and building history. With **All networks**, read the team activity log |

The other cards are single duties, such as **Privacy** or **Sanctions**. Studio
says on each what it allows.

A role for one network does not include the team, the log or the backups. To let
somebody manage the team, give them **Administrator** for **All networks**.

## Change what somebody may do

1. Under **Settings**, **Team**, open the menu "⋯" of the person and choose
   **Manage access**.
2. Under **Where**, choose the network or **All networks**. Then choose a
   role the person does not already have there.
3. Choose **Give role** and confirm.

Whoever invited the person knows the first password. Until the person has chosen
their own, Atoll hides roles that this helper could not give. Give the person
a [new password](#give-somebody-a-new-password) yourself first.

To take a role away, choose **Remove** with its name in the same menu.

Here you can also make a second **Owner**, for all networks. That is a good
idea, because only an owner can help another owner in Studio. An owner may do
everything, so choose somebody you trust completely. Only the first owner is
safe from them: nobody can disable or erase this sign-in or give it a new
password in Studio.

## Give somebody a new password

Do this if they forgot it or if the 7 days are over.

1. In the menu of the person, choose **New password**, then **Make a new
   password**.
2. Copy the text and send it to this person alone.

They are signed out everywhere and choose their own password again. You need
every right that they have. If their Minecraft account was linked, they [link it
again](who-can-join.md#people-who-are-online).

Tokens that they made for programs go on working. They can end them under
**Settings**, **Team**, **Tokens for programs**. To end them all at once, disable
the sign-in and enable it again. An owner has to do it themselves, because nobody
can disable an owner.

## Change your own password

Open the button with your initial, choose **Change password** and enter the old
and the new one. This signs you out everywhere else, also on the command line.
Tokens that you made for programs go on working.

## I forgot my password

Ask somebody who runs the network for a new one, as above. If you are the first
or the only owner, choose a new one on the computer that runs Atoll.

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.
In an unpacked archive, replace `atoll` with `./atoll`.

1. Stop Atoll.
2. Run this. It asks for the new password twice and does not show it.

   ```sh
   atoll auth reset-password owner
   ```

   Use your own sign-in name if it is not `owner`, and the same `--data-dir` as
   when you started the server.
3. Start Atoll and sign in.

On a server with systemd, the commands are:

```sh
sudo systemctl stop atoll.service
sudo -u atoll atoll auth reset-password owner --data-dir /var/lib/atoll/control
sudo systemctl start atoll.service
```

Stopping Atoll disconnects all players. Whoever can open the folder with the
data can choose a new password too, so keep other people out of it.

## When somebody leaves

1. If they are an owner, remove the **Owner** role first.
2. In their menu, choose **Disable sign-in**.
3. Confirm the change.

Their sign-ins and the tokens they made for programs stop working.

To let them back in, open **Disabled sign-ins** and choose **Enable sign-in**.
They get a new password and their old roles. Their tokens stay ended.

## Next

- [Choose who can join](who-can-join.md) explains how to link a team member's Minecraft account.
- [Moderate chat and players](moderation.md) walks a moderator through a report.
- [Answer players](support.md) shows your team how to reply in game.
