# Moderate chat and players

You'll review a report in Studio, decide what to do and leave a record
the rest of the team can check.

**You need** the **Moderator** role on the network or **Owner** access.
Ask the owner to [give you access](#who-can-moderate) if needed.

## Before you invite players

**New networks have no chat filter rules.** A player's Microsoft account
filter setting has no effect in Atoll. Minecraft's report screen has no
signed messages to attach because Atoll sends unsigned chat. Tell players
to use `/report <player> <reason>`. Agree who will [check reports](#answer-a-report)
under **Players** → **Inbox**.

Ask a member of the team to [set up a chat filter](#set-up-a-chat-filter)
if you want Atoll to hide certain messages.

<a id="add-a-moderator"></a>
## Who can moderate

An **Owner** [invites somebody](invite-helpers.md#invite-somebody) and chooses
**Moderator**. If the person has a sign-in already, the owner [adds the
role](invite-helpers.md#change-what-somebody-may-do).

By default, moderators can set mutes and bans of up to 30 days.
Studio offers timed choices up to 7 days. Only an **Owner** can use
**For ever** or lift a permanent ban or mute. A duration over 3,653
days needs the same authority, but still has an end date. Moderators read [support
conversations](support.md) but cannot answer them. For that, they also need the
role **Support**.

<a id="your-role-is-for-one-network"></a>
If you moderate several networks, choose one in the header.

## Warn, mute, kick or ban

1. Open **Players** and type a name into **Find a player**.
2. Choose the player.
3. Choose **Kick, mute or ban**.
4. Choose an action under **What**.
5. For a mute or ban, set **How long**.
6. Fill in **Reason shown to the player**.
7. Choose the matching button, such as **Mute for 10 minutes**.
8. Check the name and effect before you confirm.

Each decision belongs to a report, so others can see why it was made. If there
is none, Studio writes one with the same reason and closes it.

A mute stops public, global, party, clan and team chat. It also stops private
messages and messages in channels you created. Players can still use
`/support` and `/appeal`.

The length counts from the moment you confirm. A kick follows the player if they
change servers once before that. It is refused if they have left.

A muted player reads why, where and for how long when the mute starts, and again
each time they try to write.

A ban or mute stays with the account when the player changes their name.
If another player takes the old name, lists in the game mark the earlier
player with “(former name)”.

## Lift a ban or a mute

1. Open **Players** and choose the player. Active bans and mutes
   also appear above the player list.
2. Choose **Unban** or **Unmute**.
3. Check **Why (only the team sees it)**. Replace the suggested reason
   with your own.
4. If **When** appears, keep **Now** to end it immediately or pick an
   earlier end time to shorten it.
5. Check the effect and confirm with **Unban**, **Unmute** or the
   button showing the new time.

Ask a different moderator to reverse a decision you made. An **Owner**
can reverse their own decision while no appeal is waiting. The history
and audit log record who made the change.

## Answer a report

Players type `/report <player> <reason>` in the game. Atoll can attach
up to eight recent public messages by that player delivered to the
reporter. A report can arrive without messages.

1. Open **Players** → **Inbox**.
2. Choose the report and check its evidence.
3. To act on the report, choose **Kick, mute or ban** and follow
   [the steps above](#warn-mute-kick-or-ban). To finish without a
   punishment, choose **Close report**.
4. When closing, check **Why (only the team sees it)**. Replace
   “Nothing wrong” if another reason fits better.
5. Confirm with **Close report**.

**It worked if the closed report appears under Done.**

Answering assigns the report to you. If it's still open after you acted,
**Close report** offers the decision you made. To claim it in advance
when working with others, choose **More actions** → **I’ll take it**.
Find your reports under **Mine**.

## Read the chat

1. Open **Players** → **Chat**.
2. Open **More filters**.
3. Enter a **Public channel** or select a **Player**.
4. Choose **Apply filters**.
5. Choose **Pause** to read without new messages moving the page.
6. Choose **Resume** to see new messages again.

## Decide an appeal

A player with a mute can appeal in the game with `/appeal` and a reason, such as
`/appeal I did not spam`. Appeals are in the **Inbox** too. To
[let banned players appeal](ban-appeals.md), enable a separate web page.
Keep another contact method available for anyone who cannot get a code.

1. Open the appeal. Only someone outside the original decision can decide it.
2. Under **Your answer**, choose **Keep the mute**, **Take back the mute**
   or, if offered, **Shorten the mute**.
3. If you shorten it, set **Time left from now**.
4. Fill in **Why (only the team sees it)**.
5. Write an **Answer to the player**.
6. Review and confirm your choice.

The player can check the answer with `/appeal status`. For an appeal
sent with a code, anyone with the code can read the answer. Leave out
names and team notes.

## Change what a moderator may do

1. As an **Owner** or **Administrator**, open **Settings** → **Team** →
   **Staff and limits**.
2. Under **Staff member**, choose somebody else by name. The list
   includes everybody who can mute or ban in this network, also with only
   the **Sanctions** role. New staff must choose their own password first.
3. Set **Longest mute or ban (hours)**.
4. Under **Kinds**, type allowed actions, such as `warn, mute`. Other
   choices are `kick`, `ban` and `confine`. Leaving it empty allows all kinds.
5. Leave **May act on address ranges** off unless this person should be
   able to ban a whole range of IP addresses.
6. Choose **Review entry**.
7. Check the limits and choose **Save staff entry**.

Studio keeps an existing rank and uses the role default for a new entry.
You can see the rank under **Technical details**.
If a display name matches a sign-in name or looks like an email address,
you see **Staff member**. A short code distinguishes identical names.

[Staff directory](../architecture/cases.md#staff-directory) has all the rules.

## When a moderator leaves

An **Owner** takes the role away or [disables the
sign-in](invite-helpers.md#when-somebody-leaves). Other moderators can now claim
their reports and appeals.

## Known limit

A staff link does not protect a character from moderation. Rank alone
does not stop someone from acting on another moderator's character.
Ask someone else to handle a case involving your own character.

`audit.query` in the
**Developer console** names who set, lifted and decided what. It needs the role
**Auditor**, **Administrator** or **Owner** for all networks.

## Set up a chat filter

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. As **Owner**, **Administrator** or **Developer**, [sign in at the terminal](terminal.md#sign-in-and-run-an-operation).
2. Run `atoll ops call network.directory` and copy the network ID.
3. Replace `<id>` with that ID and read the current rules. Look for
   `revision` at the top level of the reply.

   ```sh
   atoll ops call chat.config.get --scope '{"network":"<id>"}'
   ```

4. Start with this example for a new network. Replace the sample phrase.
   If rules exist, include those you want to keep and change
   `expected_revision` to the current number. **This replaces every rule
   in the default filter.**

   ```sh
   atoll ops call chat.config.update --scope '{"network":"<id>"}' --review --input '{
     "expected_revision": 0,
     "change": {"filter": {"name": "default", "rules": [
       {"matcher": {"pattern": "sample phrase"}, "action": "mask"}
     ]}}
   }'
   ```

5. Read the plan and type `apply` to confirm.
6. Try the phrase in a lobby channel that uses the `default` filter.
   The whole message should become `***`.

The first matching rule wins. A list can miss abuse or hide harmless
messages. [Test more rules](../architecture/chat.md#configure-and-inspect)
with `chat.filter.evaluate`.

## Without a browser

[Moderate from a program](../architecture/cases.md#moderate-from-a-program)
lists the operations in order.

## Next

- [Answer players](support.md) covers private requests for help.
- [Get notifications in Discord](notifications.md) alerts your team to new reports.
- [Answer a privacy request](privacy-requests.md) explains how long records stay.
