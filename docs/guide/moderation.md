# Moderate chat and players

At the end, you can answer reports, warn, mute, kick and ban. You need the role
**Moderator** in the network. All pages are in Studio.

## Before you invite players

**New networks have no chat filter rules.** A player's Microsoft account
filter setting changes nothing in Atoll. The proxy delivers unsigned chat,
so Minecraft's report screen has no signed messages to attach. Tell players
to use `/report <player> <reason>` and agree who will check
[Players, Inbox](#answer-a-report).

As the **Owner**, [sign in at the terminal](terminal.md#sign-in-and-run-an-operation).
Run `atoll ops call network.list` and replace `<id>` with your network ID.
First read the current rules and the top-level `revision`.

```sh
atoll ops call chat.config.get --scope '{"network":"<id>"}'
```

On a new network the revision is 0. This example masks messages containing
“sample phrase” in all channels that use the `default` filter. Replace the
phrase with one you want to filter. **The list replaces all rules in that
filter.** If rules exist, keep the ones you need and use the current revision.

```sh
atoll ops call chat.config.update --scope '{"network":"<id>"}' --review --input '{
  "expected_revision": 0,
  "change": {"filter": {"name": "default", "rules": [
    {"matcher": {"pattern": "sample phrase"}, "action": "mask"}
  ]}}
}'
```

Read the plan and type `apply` to confirm. Check the rules again. Try the
phrase in the lobby and check that the whole message becomes `***`. The first
matching rule wins. [Test more rules](../architecture/chat.md#configure-and-inspect)
with `chat.filter.evaluate`. A list of phrases can miss abuse and mask harmless
messages.

<a id="add-a-moderator"></a>
## Who can moderate

An **Owner** [invites somebody](invite-helpers.md#invite-somebody) and chooses
**Moderator**. If the person has a sign-in already, the owner [adds the
role](invite-helpers.md#change-what-somebody-may-do).

A moderator can set mutes and bans of up to 30 days. Studio offers 7 days at
most. Only an **Owner** can set one for ever, and only an **Owner** can lift
it. A ban of more than ten years counts as one for ever. Moderators read [support
conversations](support.md) but cannot answer them. For that, they also need the
role **Support**.

<a id="your-role-is-for-one-network"></a>
If Studio asks you for a network, you need [another
address](invite-helpers.md#your-role-is-for-one-network).

## Warn, mute, kick or ban

1. Open **Players** and type a name into **Find a player**.
2. Choose the player.
3. Choose **Kick, mute or ban**.
4. Choose the action, the length and a reason. The player sees the reason.
5. Choose the button, such as **Mute for 10 minutes**, read what will happen and
   confirm.

Each decision belongs to a report, so others can see why it was made. If there
is none, Studio writes one with the same reason and closes it.

A mute closes every chat: public, global, party, clan and team chat, private
messages and the chats you made yourself. `/support` and `/appeal` stay open.

The length counts from the moment you confirm. A kick follows the player if they
change servers once before that. It is refused if they have left.

A muted player reads why, where and for how long when the mute starts, and again
each time they try to write.

A punishment belongs to the person, not to the name. If somebody else takes a
Minecraft name that a player gave up, lists in the game show the earlier player
with "(former name)".

## Lift a ban or a mute

1. Open **Players**. If somebody is banned or muted, a line above the list says
   so. Choose it. You can also open the player: the line under the name says the
   same.
2. Choose **Unban** or **Unmute**.
3. **Now** ends it at once. Choose a later time to make it shorter instead.
4. The reason is filled in, and only the team sees it. Confirm.

Moderators cannot take back their own decision. Somebody else has to do it. An
**Owner** can, so that a network with one person on its team can correct a
mistake. The history and the audit log say so.

## Answer a report

Players report somebody in the game with `/report <player> <reason>`. Atoll
keeps the last public messages that the reporter saw.

1. Open **Players**, then **Inbox**.
2. Choose the report and read it.
3. Choose **Kick, mute or ban**, or **Close report**. Closing asks for a reason
   that only the team sees and fills in "Nothing wrong".

Your answer takes the report by itself. If the player was punished but the
report is still open, **Close report** offers that decision. In a team, **More
actions**, then **I’ll take it** shows the others that you work on a report.
**Mine** shows the reports that you took, **Done** the closed ones.

## Read the chat

Open **Players**, then **Chat**. New messages appear at once. **Pause** stops
the page while you read. To see one channel or one player, open **More
filters**, fill it in and choose **Apply filters**.

## Decide an appeal

A player with a mute can appeal in the game with `/appeal` and a reason, such as
`/appeal I did not spam`. Appeals are in the **Inbox** too. A banned player
cannot appeal through Atoll yet, so tell them another way to reach you.

1. Open the appeal. You can decide it only if you took no part in the decision.
2. Choose to keep, shorten or end the ban or mute.
3. Write a reason for the staff and an answer to the player.
4. Confirm.

After an appeal, somebody else always decides, also when the first decision came
from an owner.

## Change what a moderator may do

1. Open **Settings**, **Team**, then **Staff and limits**.
2. Choose the moderator.
3. Enter 1 as the rank. Ranks have no effect on players yet.
4. Set the longest mute or ban in hours. Under **Kinds**, type the actions they
   may use, such as `warn, mute`. The others are `kick`, `ban` and `confine`.
5. Choose **Review entry** and confirm.

Nobody can change their own entry. To ban a whole range of IP addresses, a
person needs a permission in this entry, which a second **Owner** or
**Administrator** gives. [Staff
directory](../architecture/cases.md#staff-directory) has all the rules.

## When a moderator leaves

An **Owner** takes the role away or [disables the
sign-in](invite-helpers.md#when-somebody-leaves). Other moderators can now claim
their reports and appeals.

## Known limit

Atoll does not know yet which player belongs to a moderator. So a moderator can

- lift or shorten the punishment of their own player, if somebody else set it,
- decide the appeal of their own player,
- punish the player of another moderator, whatever the ranks are.

Agree in the team that nobody handles their own player. `audit.query` in the
**Developer console** names who set, lifted and decided what. It needs the role
**Auditor**, **Administrator** or **Owner** for all networks.

## Without a browser

[Moderate from a program](../architecture/cases.md#moderate-from-a-program)
names the operations and their order. To give players their data, erase it or
set how long Atoll keeps records, see [Answer a privacy
request](privacy-requests.md).
