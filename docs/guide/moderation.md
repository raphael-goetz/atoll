# Moderate chat and players

At the end, you can answer reports, warn, mute, kick and ban. You need the role
**Moderator** in the network. All pages are in Studio.

<a id="add-a-moderator"></a>
## Who can moderate

An **Owner** [invites somebody](invite-helpers.md#invite-somebody) and chooses
**Moderator**. If the person has a sign-in already, the owner [adds the
role](invite-helpers.md#change-what-somebody-may-do).

A moderator can set mutes and bans of up to 30 days. Studio offers 7 days at
most. Only an **Owner** can set one for ever, and only another **Owner** can
lift it. A ban of more than ten years counts as one for ever. Make sure that
there is a second owner first. Moderators read [support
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
5. If there is no report about this player, the button says **Review report**.
   Choose it and confirm. Each decision belongs to a report, so others can see
   why it was made.
6. Choose **Next**, read what will happen and confirm.

The length counts from the moment you confirm. A kick follows the player if they
change servers once before that. It is refused if they have left.

A muted player reads why, where and for how long when the mute starts, and again
each time they try to write.

A punishment belongs to the person, not to the name. If somebody else takes a
Minecraft name that a player gave up, lists in the game show the earlier player
with "(former name)".

## Lift a ban or a mute

Somebody else has to do this, not the person who set it. Studio has no button
for it yet.

1. Open the player and copy the **Player reference** under **Technical
   details**.
2. Open **Settings**, **Developer console**, then `sanction.list`. Enter the
   reference as `subject`.
3. In the answer, copy the `subject_revision` and the `id` of the ban or mute.
4. Open `sanction.revoke`. Enter `subject`, `id`, the number from step 3 as
   `expected_revision`, and a reason.
5. Choose **Review change** and confirm.

To make it shorter instead, open `sanction.reduce` in step 4 and also enter
`duration_seconds`, counted from now.

## Answer a report

Players report somebody in the game with `/report <player> <reason>`. Atoll
keeps the last public messages that the reporter saw.

1. Open **Players**, then **Inbox**.
2. Choose the report and read it.
3. Choose **Nothing wrong**, or **Kick, mute or ban**.

If the player was punished but the report is still open, choose **Claim**, then
**Close with an existing sanction** or **Close with a different reason**.
**Mine** shows the reports that you took, **Done** the closed ones.

## Read the chat

Open **Players**, then **Chat**. New messages appear at once. **Pause** stops
the page while you read. To see one channel or one player, open **More
filters**, fill it in and choose **Apply filters**.

## Decide an appeal

A player with a mute can appeal in the game with `/appeal` and a reason, such as
`/appeal I did not spam`. Appeals are in the **Inbox** too. A banned player
cannot appeal through Atoll yet, so tell them another way to reach you.

1. Open the appeal and choose **Claim**. You can do that only if you took no
   part in the decision.
2. Choose to uphold, shorten or lift the sanction.
3. Write a reason for the staff and an answer to the player.
4. Confirm.

Nobody can shorten or lift their own decision. Another moderator has to do it.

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
