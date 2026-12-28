# Moderate chat and players

At the end, you have a moderator who can answer reports, warn, mute, kick and
ban. To add the moderator you need the role **Owner**. The moderator needs only
a browser. All pages are in Studio.

## Add a moderator

1. Open **Settings**, then **Team**.
2. Choose **Invite somebody**.
3. Fill in the display name, the sign-in name and a password with at least 12
   characters.
4. Choose **Create sign-in**.
5. In the menu of the new row, choose **Manage access**.
6. Choose the role **Moderator** and your network.
7. Choose **Give role**, then **Done**.
8. Give the person the address of Studio, the sign-in name and the password.

A moderator can set mutes and bans of up to 30 days. Only an **Owner** can set
one for ever. Moderators read [support conversations](support.md) but cannot
answer them. For that, give them the role **Support** as well.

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

## Answer a report

Players report somebody in the game with `/report <player> <reason>`. Atoll
keeps the last public messages that the reporter saw.

1. Open **Players**, then **Inbox**.
2. Choose the report and read it.
3. Choose **Nothing wrong**, or **Kick, mute or ban**.

If the player was punished but the report is still open, choose **Close with an
existing sanction**. **Mine** shows the reports that you took, **Done** the
closed ones.

## Read the chat

Open **Players**, then **Chat**. New messages appear at once. **Pause** stops
the page while you read. **More filters** shows one channel or one player.

## Decide an appeal

A player with a mute can appeal in the game with `/appeal`. Appeals are in the
**Inbox** too. A banned player cannot appeal through Atoll yet, so tell them
another way to reach you.

1. Open the appeal and choose **Claim**. You can do that only if you took no
   part in the decision.
2. Choose to uphold, shorten or lift the sanction.
3. Write a reason for the staff and an answer to the player.
4. Confirm.

Nobody can shorten or lift their own decision. Another moderator has to do it.

## Change what a moderator may do

1. Open **Settings**, **Team**, then **Staff and limits**.
2. Enter the account ID of the moderator.
3. Set the longest mute or ban in hours, and the actions they may use.
4. Choose **Review entry** and confirm.

Nobody can change their own entry. A network with one manager needs a second one
to let the first ban address ranges.
[Staff directory](../architecture/cases.md#staff-directory) has all the rules.

## When a moderator leaves

1. Open **Settings**, then **Team**.
2. In the menu of their row, choose **Manage access** and remove the role.
3. If they leave the team, choose **Disable sign-in**.

Other moderators can now claim their reports and appeals.

## Data retention and privacy requests

How to give players their data, erase it and set how long Atoll keeps records is
in [Answer a privacy request](privacy-requests.md).

## Known limit

Atoll does not know yet which player belongs to a moderator. So a moderator can

- lift or shorten the punishment of their own player, if somebody else set it,
- decide the appeal of their own player,
- punish the player of another moderator, whatever the ranks are.

Agree in the team that nobody handles their own player. The activity history
names who set, lifted and decided what.

## Without a browser

The operations are `player.lookup`, `moderation.case.open`, `sanction.issue`,
`moderation.case.list` and `moderation.appeal.decide`.
[Moderate from a program](../architecture/cases.md#moderate-from-a-program)
explains the order.
