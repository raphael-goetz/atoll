# Invite somebody to help you

At the end, somebody else can sign in to Studio and do the work that you gave
them. You need the role **Owner**. An **Administrator** for all networks can
invite people too, but can only give roles whose rights they have themselves:
Administrator, Developer, Builder, Viewer and Auditor.

## Invite somebody

1. In Studio, open **Settings**, then **Team**.
2. Choose **Invite somebody**.
3. Enter the name. Studio suggests a sign-in name. Choose **Next**.
4. Choose [what they may do](#what-each-role-may-do). With more than one
   network, also choose where. Choose **Next**.
5. Read what will happen and choose **Create the invitation**.
6. Choose **Copy the invitation** and send it to this person alone, never to a
   group or a public channel. **You see the password only now.**
7. Choose **Done**.

The invitation has the address of Studio, the sign-in name and a password that
works for 7 days. The person signs in with it and must then choose their own.
Until they do, they can do nothing else.

### Make the address work for them

- **If the address starts with `http://127.0.0.1`,** it works only on the
  computer that runs Atoll. Somebody else needs an account on that computer and
  a tunnel, as in [Open Studio](installation.md#open-studio).
- **If the role is for one network,** the address needs the network in it. See
  the next section.

<a id="your-role-is-for-one-network"></a>
### If Studio asks for a network

With a role for one network, Studio opens almost empty, with the button **Choose
a network**, and then asks for an ID. The address in the invitation does not
name the network yet.

Whoever invited you opens Studio, chooses **Home** and copies the address from
the browser. It looks like `http://127.0.0.1:8080/?network=net_...`. Open that
address and save it as a bookmark.

## What each role may do

Studio shows the first three. The others are under **More roles**.

| Role | May do |
|---|---|
| **Moderator** | Handle reports and appeals, read the chat, kick, mute or ban players for up to 30 days |
| **Builder** | Change maps, upload pictures, models and sounds, give players custom items. Somebody else publishes the work |
| **Administrator** | Run servers and their consoles, maps and content. For all networks also invite people and make backups. No reports |
| **Support** | Answer players who ask for help |
| **Developer** | Start, change and stop servers, read their files, prepare content |
| **Viewer** | See how the network is doing |
| **Auditor** | Read the log of everything the team does. This role is for all networks |

The other cards are single duties, such as **Privacy** or **Sanctions**. Studio
says on each what it allows.

A role for one network does not include the team, the log or the backups. To let
somebody manage the team, give them **Administrator** for **All networks**.

## Change what somebody may do

1. Under **Settings**, **Team**, open the menu "⋯" of the person and choose
   **Manage access**.
2. Choose the role. Under **Where**, choose the network or **All networks**.
3. Choose **Give role** and confirm.

Whoever invited the person knows the first password. Until the person has chosen
their own, Atoll refuses a role that this helper could not give. Give the person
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

<a id="i-forgot-my-password"></a>
## If you forgot your password

Ask somebody who runs the network for a new one, as above. If you are the first
or the only owner, choose a new one on the computer that runs Atoll:

1. Stop Atoll.
2. Run this. It asks for the new password twice and does not show it.

   ```sh
   ./atoll auth reset-password owner
   ```

   Use your own sign-in name if it is not `owner`, and the same `--data-dir` as
   for `atoll up`.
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

1. In the menu of the person, choose **Disable sign-in** and confirm. For an
   owner, first remove the role **Owner**.
2. Their sign-ins and the tokens that they made for programs stop working.

To let them back in, open **Disabled sign-ins** and choose **Enable sign-in**.
They get a new password and their old roles. Their tokens stay ended.
