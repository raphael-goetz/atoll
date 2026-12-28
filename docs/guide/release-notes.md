# Release notes

What you have to do or will notice when you [update Atoll](upgrades.md), newest
first. There is no numbered release yet, so every version calls itself 0.0.0.
`atoll --version` also shows the source revision.

## Version 0.0.0

You cannot go back to an older version after the first start. It cannot open the
data or the backups of this one. See
[Store versions](../architecture/store-versions.md).

### Update other machines before you use map lighting

Update the node agents before you enable
[map lighting on Arena](../architecture/distros.md#dynamic-lighting). Older
agents refuse assignments that require `dynamic_light` as `invalid_manifest`.

### Submit open drafts again

- Update the control host first, then the nodes. Earlier versions cannot read
  the releases and submissions of this one correctly, so the only way back is
  the backup from before the upgrade.
- A draft that was submitted or approved before the upgrade has to be submitted
  and approved again. Until then approval, publication and guarded rollouts
  refuse it with "This submission is from before the upgrade". Change and save
  the draft in Studio and choose **Request review**, or call
  `kraken.review.request` for it as it is. Start a promotion or a restore again.
- Releases from before this version do not say which files their packs use, also
  when you promote them. A release that changes only texts or other entries
  outside the pack keeps the pack that players have. The first release with a
  change to the resource pack records its files, and its comparison lists every
  file of the pack as new.
- A server whose template names a `required_entry` that is not in its release,
  or with another schema, no longer starts. Correct the template first.

### Set old service secrets again

Before granting a secret, update the template's pinned server executable to a build that
accepts secrets on its startup pipe. The agent advertises `service_secrets`
in its heartbeat. A node without that signal cannot take a revision with
grants. The signal covers the agent only. An older pinned executable can
still reject the startup message.

An installation-wide `secret.list` shows `network_id` as `null` for older
credentials and ones set before the first network existed. No server gets
these entries. [Set the credential again](make-a-game.md#give-a-game-a-service-secret)
in its intended network, then remove the old entry with `secret.delete`
from the installation scope using `"unbound": true` and no `network_id`.
When several networks exist, select one for each change.

The store holds ciphertext. Keep the control host's separate `secrets.key`
with the protected backup. Restoring the store alone leaves values unreadable.

### Roles reach support conversations

[Live support](support.md) stores private conversations with players. Existing
role holders get access without a new assignment:

- `supporter` can read and answer them, and read and write staff notes.
- `moderator` and `admin` can read, assign and escalate them. They cannot
  answer or read notes unless they also hold `supporter`.
- The owner can do all of it.
- A custom role or token that already holds `support.read` or `support.respond`
  gets what these grants allow now. Tokens see states, but no message text, and
  cannot answer.

Check who holds these roles and grants before you tell players about `/support`.

The proxy now answers `/support` itself, before a server sees it. If one of your
servers has its own `/support` command, players no longer reach it. Rename it.

### NPCs with a place and holograms

A network of `atoll up` gets version 4 of `atoll.npc` and the new schema
`atoll.hologram` at the next start. In another network, install the built-in
types again, as above. NPCs of versions 1 and 2 have no place. To show one,
bring it to version 4 with `kraken.draft.patch` and add `placements`. The two
consequences above hold for this step as well. Version 3 keeps its placements
and skins. A skin must be 64 by 64 pixels. Version 4 adds the option
`"follow_viewer": true` to turn the NPC's head towards nearby players. All
existing NPCs keep their placed facing.

An operation approved with `menu.actions.approve` can now be started from a
menu slot, an NPC, a reply in its dialogue and a hologram. This includes the
approvals given before the upgrade. Look through them with
`menu.actions.list` and take back with `menu.actions.revoke` what players
should not start there.

### Players link Discord again

Links between a Minecraft player and a Discord account that an earlier version
stored never proved who owns the Discord account. The first start of this
version deletes them and their open codes. Players link again with
`/link discord` after you [set up Discord](discord.md). The previous version
refuses a store that this version has started with, so going back means
restoring the backup taken before the update.

The operations `discord.link.request`, `discord.link.confirm` and
`discord.link.remove` and the grant `discord.link` no longer exist. The role
`integration.discord` holds no Discord grant any more; remove it from accounts
and revoke tokens that were issued only for it. A custom role that names
`discord.link` keeps its other grants and can be assigned and removed as before.
Webhooks to Discord keep working and need no change.

If you build your own host program with an external verifier that uses the
provider name `discord`, its links stay as they are, but it can no longer add new
ones: only the signed command does. Remove such links with `player.unlink` if you
do not trust them.

### Add the second menu type

This concerns networks that installed the menu and NPC schemas with an earlier
version. In Studio, choose **Install built-in types** on the page
**Content**, or run `kraken.schema.install_interactions`. It
adds version 2 of `atoll.menu` and version 4 of `atoll.npc` next to the
earlier versions, and the new schema `atoll.hologram`. Entries of earlier
versions stay valid, menus of version 1 keep working, and Tern can draft menus
again.

New menus use version 2. A menu of version 1 cannot name an operation, move a
player to another group or give a kit with the built-in roles. To bring one to
version 2, call `kraken.draft.patch` in a draft with `"version": 2`, with your
edits or with `"edits": []`, then submit and publish the draft. The fields stay
the same.

Bringing a menu to version 2 or an NPC to version 4 has two consequences,
because a release that is brought back must keep every entry's schema version:

- `kraken.release.restore` refuses a whole earlier release that holds the
  entry in an earlier version ("restore would change the deployed schema version").
  Restore the other entries by naming their IDs in `entries`, or correct the
  entry in a draft and publish that. If one of the two releases carries its own
  build, only the draft is left.
- `kraken.rollout.schedule` refuses the release that moves the entry, because
  it could not go back by itself. Publish that release directly, and use
  guarded rollouts again for the ones after it.

### Webhook addresses are hidden

`webhook.get` and `webhook.list` return only scheme and host of an address, for
example `https://receiver.example.invalid/…`. Change scripts that read the full
address, and keep the addresses somewhere else. They are sealed with a second
key file, `webhook-urls.key`, next to `webhooks.key` in the data directory.
Atoll's backups hold both; if you copy files by hand, copy both. See
[the address is a secret](../architecture/webhooks.md#the-address-is-a-secret).

### Save a local model provider again

A model provider at a loopback or private address, so every local provider,
now needs a permission that only an owner of the whole installation has. One
saved by an earlier version is not contacted until an owner opens **Tern
settings** in each network concerned, checks the address and saves it again.
Until then Tern says so and AI moderation assist is off; it resumes by itself
after the save. A provider at a public address keeps working.

### Changes for scripts

These versions add `atoll auth login`, which keeps a session for later
commands. Scripts on a machine or account where somebody signed in see this:

| Command | Before | Now |
| --- | --- | --- |
| `atoll system info`, `atoll ops list`, `atoll ops describe` after a sign-in | Answered from this machine with exit code 0 | Ask the host of the sign-in. Exit code 3 if the session has ended, 6 if the host does not answer. The message names the host. |
| The same commands if `~/.atoll/sessions.json` is damaged or other users can read it | Did not read a file | Exit code 7 until you sign in again or remove the file. If the file is damaged, or other users can change it or its directory, `atoll auth login` needs `--server` or `ATOLL_SERVER` |
| `atoll system info` with `ATOLL_SERVER` set | Answered from this machine | Asks that server |
| `atoll ops call plan.list` | Did not exist | Returns an object with `plans` and `more` |
| A plan without `--json` | Printed the plan | Prints one more line on standard output with the next step. `--json` output is unchanged. |
| `atoll ops list` against a host, without `--json` and without `--scope` | Printed the operations | Prints one more line on standard output if operations are missing because they need a network |

A second `atoll auth login` to the same host ends the session it replaces. Its
confirmations no longer count, and commands that still run with it fail, for
example a long `atoll ops upload`. Scripts that run in parallel each use their
own `HOME` or `ATOLL_SESSION`. [Review from a
script](../architecture/ai.md#review-from-a-script) says how long the session
of a reviewer must last.

A script that must not depend on a sign-in sets `HOME` to its own directory or
names `--server` and its own `ATOLL_TOKEN`. `atoll auth logout` restores the
local answers.
