# Choose who can join

You can keep your network just for friends or close it while the team works.
A ban always overrides an invitation or a team role.

**You need** the **Developer**, **Administrator** or **Owner** role.

1. In Studio, open **Settings** → **Joining**.
2. Under **Who can join**, choose **Change**.
3. Pick one of the options below. If you choose **Only people I invite**,
   include your own Minecraft name unless you have linked your team account.
4. Choose **Save**.
5. If Studio asks about people already online, choose whether they can stay.
6. Confirm with **Change** if asked.

**It worked if the line under Who can join describes your choice.**
With an empty invitation list, only the team can join.

| Choice | Who gets in |
|---|---|
| Everyone with the address | Everybody who is not banned. This is the default. |
| Only people I invite | The people on your list, and the team. |
| Only the team | Nobody else, until you open the network or until a time you choose. |

**The team** is everybody who has a role in this network and has linked their
Minecraft account to their Studio account. The owner belongs to it as well,
but only with a linked account. A role for one server or one part of the
content alone does not count.

## Invite friends

1. With **Only people I invite** active, find **Minecraft names**.
2. Enter up to 100 names at a time. Separate them with spaces, commas or
   new lines. Capital letters don't matter.
3. Choose **Invite**. The list can hold 1,000 people.

A name on the list becomes a person when somebody joins with it for the first
time. Somebody who has been on your network before is recognized at once. From
then on your friend keeps the place under a new name, and nobody else gets in
with the old one. Until then, whoever owns the name can use the invitation, so
check the spelling.

Minecraft lets a new person take a name that somebody gave up. If the person
who gave it up was on your network under that name and has not come back since,
an invitation still means them. The new person cannot be invited until the old
one has joined with their new name.

Taking somebody off the list does not end their visit. Until they leave they can
also go to another game with `/play`. They'll need another invitation to come back unless they qualify as team members.

## Close for a while

With **Only the team** you choose under **How long?** when the network opens
again. It then lets in the same people as before you closed it. Nobody has to be
there, but Atoll has to run. The time follows the clock of the computer Atoll
runs on. If that clock is wrong, the network opens too early or too late, but
only once.

The server list then shows the maintenance text of your `atoll.server_list` or
`atoll.motd` content. Without such a text the second line says "Closed right
now".

## What a refused person reads

They read "This network is private. Ask its owner for an invitation." or "This
network is closed right now. It opens again in 2 hours." and below it your own
sentence, if you wrote one. They do not learn who is online or whether a name
is invited. Somebody who comes for the first time reads this in English,
because the client has not told its language yet.

## People who are online

Choose **They can stay until they leave** or **Send them home now** for
people who would no longer get in. Studio also tells you if you could not join yourself.

To play while only the team gets in, link your account first:

1. Invite your own name, or let everyone in, and join the network.
2. Open your own profile under **Players** in Studio, open **Link your staff
   character** and choose **Create link code**.
3. Type the command that Studio shows in the game, then `/link confirm`.

## Without account checks

A network that runs with `--offline-dev` does not ask Mojang who somebody is.
Anybody can use any name there, so an invitation or a linked account proves
nothing. Such a network accepts only connections from the same computer.

## Without the control plane

If the proxy cannot reach the control plane, nobody new gets in, invited or
not. Players read "Unable to verify access". The server list keeps the last
state the proxy knew, also after a restart.

If you go back to a version of Atoll from before this setting, that version
does not know it and lets everybody in.

## From the command line or with an agent

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.
In an unpacked archive, replace `atoll` with `./atoll`.

[Sign in at the terminal](terminal.md#sign-in-and-run-an-operation) and replace
`<id>` with the network ID.

`network.access.get` and `network.guest.list` read, `network.access.set`,
`network.guest.add` and `network.guest.remove` change. Changing and the list
need `network.write`, which the administrator, developer and owner roles have.
When somebody last joined is shown only with `players.read`. An agent or an API
token can prepare a new setting or an invitation, but a person has to confirm it.

```sh
atoll ops call network.guest.add --review --scope '{"network":"<id>"}' \
  --input '{"names":["Steve","Alex"]}'
atoll ops call network.access.set --review --scope '{"network":"<id>"}' \
  --input '{"access":"invited"}'
```

`maintenance` in the `atoll.network` settings of older content closes nothing.

## Next

- [Let your friends in](friends.md) opens the game to other computers.
- [Invite a helper](invite-helpers.md) gives someone a Studio role.
- [Change the server list](server-list.md) shows players a message while you're closed.
