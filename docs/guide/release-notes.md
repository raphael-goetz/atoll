# Release notes

What you have to do or will notice when you [update Atoll](upgrades.md), newest
first. There is no numbered release yet, so every version calls itself 0.0.0.
`atoll --version` also shows the source revision.

## Version 0.0.0

**You cannot go back to an older version after the first start.** It cannot open
the data or the backups of this one. The only way back is the backup from before
the update. See [Store versions](../architecture/store-versions.md).

### For everybody

- **Open changes of your content need a new review.** The message is "This
  submission is from before the upgrade". Change and save the content in Studio,
  then choose **Request review**. Start a promotion or a restore again.
- **Your own commands `/support`, `/play`, `/lobby` and `/hub` stop working.**
  Atoll answers them itself now. If one of your servers has such a command,
  rename it, or turn off **Players can use /play and /lobby** in the settings of
  your lobby in Studio.
- **Players read a line with your open games** when they first come to a lobby,
  and `/play` lists them. [Lead players to your games](lobby.md) says how to
  turn the line off.
- **You can choose who gets in.** Until you do, everyone with the address can
  join, as before. If you go back to a version without this setting, it lets
  everybody in. See [Who can join](who-can-join.md).
- **A password that you give somebody works for 7 days.** Then they need to have
  chosen their own. Passwords from before the update stay as they are.
- **People with a role for moderation see support conversations.** Moderators
  and administrators can read them and give them to somebody. The role
  **Support** can answer them. Custom roles and tokens with `support.read` or
  `support.respond` get what these grants allow now. Check who has them before
  you tell players about `/support`. See [Answer players who need
  help](support.md).

### If you build an archive

`cargo xtask dist` builds an archive for your own machine, even with local
changes. Keep it private. It contains Minecraft data outside Atoll's license.
For publication, [use `cargo xtask dist --release`](../development/ci.md#build-a-release-archive).
It requires a clean checkout and stops if any rights review is open.

### If players come from other computers

Start Atoll with `--friends` in place of `--listen-public 0.0.0.0:25565`. It
also opens port 8081, where players load your resource packs, so open that port
in your firewall or router. With `--listen-public` alone, players on other
computers get no packs, unless you set `--pack-base-url`. For a service, change
`ATOLL_UP_ARGS` in `/etc/atoll/atoll.env`.

### If you have more than one machine

- Update the machine with Studio first, then the others.
- Update all of them before you switch on [map lighting for
  games](../architecture/distros.md#dynamic-lighting). Older ones refuse such
  servers with `invalid_manifest`.

### If a server does not start any more

The settings of the server name a `required_entry` that is not in its content,
or that has another type. Correct the settings.

### If you use secrets for games

- Set old secrets again. Those that `secret.list` shows with `network_id: null`
  reach no server.
  1. [Set the secret again](make-a-game.md#give-a-game-a-service-secret) in its
     network.
  2. Remove the old one with `secret.delete` for the whole installation, with
     `"unbound": true` and no `network_id`.
- Before you give a secret to a server, update the server program that its
  settings name. An older one can refuse to start.
- Atoll encrypts `secrets.key` inside the backup along with your game secrets.
  Never leave a loose copy beside the backup. Keep the separate
  [recovery key](backups.md) off the host and away from the backup disk.
  You need it to restore the network.

<a id="players-link-discord-again"></a>
### If players linked Discord accounts

The first start deletes all links, because older versions never checked who owns
the Discord account. Players link again with `/link discord` after you [set up
Discord](discord.md). Webhooks to Discord need no change.

The role `integration.discord` and the grant `discord.link` do nothing any more.
Remove the role, and revoke tokens that you made only for it. If you built your
own program that checks accounts under the name `discord`, its links stay, but
it cannot add new ones.

<a id="add-the-second-menu-type"></a>
### If you have menus or characters in the lobby

- In Studio, open **Content** and choose **Install built-in types**. This adds
  the new types of menus, NPCs and holograms. A network of `atoll up` does it by
  itself.
- Old menus go on working, but cannot start an operation, send a player to a
  game or give a kit. Old NPCs of versions 1 and 2 have no place in the world,
  so players do not see them. [Bring an entry to a new
  version](../architecture/hud-menu-runtime.md#bring-an-entry-to-a-new-version)
  says how to change them, and what you can then no longer undo.
- NPCs, their dialogues and holograms can now start the operations that you
  approved for menus. Look through `menu.actions.list` and take back with
  `menu.actions.revoke` what players should not start.

### If you use webhooks

`webhook.get` and `webhook.list` show only the first part of an address. Keep
the full addresses somewhere else. They are sealed with a second file,
`webhook-urls.key`, beside `webhooks.key`. Backups of Atoll hold both. If you
copy files by hand, [copy
both](../architecture/webhooks.md#the-address-is-a-secret).

### If Tern uses a model on your own machine

Tern does not contact it until an **Owner** opens **Settings**, **Tern** in each
network, checks the address and saves it again. A provider at a public address
keeps working.

### If you have scripts

The first `atoll up` in a terminal now asks for the password of the owner.
Without a terminal nothing changes: use `atoll auth bootstrap`. The text at the
start is new, so read the addresses with `atoll up --json` or `atoll status`.

A script that signs in with a password that somebody else made gets "Choose your
own password first". Choose one in Studio before the script runs.

`atoll auth login` now keeps a session, and later commands use it. A script on
the same account then talks to that Atoll, and can end with another exit code.
To avoid this, give the script its own `HOME`, or `--server` and `ATOLL_TOKEN`.
[Scripts and a saved sign-in](../api/README.md#scripts-and-a-saved-sign-in)
lists every difference.
