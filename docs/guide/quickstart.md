# Try Atoll on your computer

Start a lobby on your computer, join it and open a game for friends. You need
Linux or macOS and Minecraft Java Edition 26.4.1 with your own account.
Atoll is pre-alpha. Use a fresh world and check the
[known issues](../STATUS.md#known-issues-and-follow-ups).

## Start from source

There is no binary release to download yet. Install Git and
[Rust with rustup](https://rustup.rs/). In a terminal, run

```sh
git clone https://github.com/raphael-goetz/atoll
cd atoll
cargo xtask studio
cargo xtask games
cargo run --locked -p atoll -- up
```

The first build downloads tools, dependencies and
[server data](../../crates/atoll-server/README.md#build-inputs-and-offline-test).
Leave the terminal open and [choose your password](#stand-in-your-own-lobby).
On later starts, run the last command in the same folder.

## Start from an archive

If you [built an archive](installation.md#build-an-archive-from-source)
instead, use the archive for your platform and its `.sha256` file.
The example below is for Linux on a 64-bit Intel or AMD processor.

1. Open a terminal in the folder with the two files. Check the archive, and go
   on only if the answer ends with `OK`. Use the name of your archive.

   ```sh
   sha256sum -c atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz.sha256
   ```

   On macOS, write `shasum -a 256 -c` in place of `sha256sum -c`.
2. Unpack it and go into the new folder.

   ```sh
   tar -xzf atoll-0.0.0-x86_64-unknown-linux-gnu.tar.gz
   cd atoll-0.0.0-x86_64-unknown-linux-gnu
   ```

3. Start Atoll.

   ```sh
   ./atoll up
   ```

   If macOS refuses to open it, see [Troubleshooting](troubleshooting.md).

## Stand in your own lobby

1. Choose a password for Studio, with at least 12 characters, and type it twice.
   You do not see it while you type. After a few seconds you read:

   ```text
   Atoll is ready.

     Studio     http://127.0.0.1:8080/, sign in as owner
     Minecraft  127.0.0.1:25565, with Java Edition 26.4.1

   Press Ctrl-C to stop.
   ```

   Keep this window open. Atoll runs in it.
2. In Minecraft, choose **Multiplayer**, then **Direct Connection**, and enter
   `127.0.0.1:25565`.

**It worked if you stand on a stone platform in an empty world.** This is your
lobby. If you step off the platform, you are put back on it.

Now open `http://127.0.0.1:8080/` in your browser and sign in as `owner`.
**Home** shows your lobby with one player in it: you.

<a id="let-friends-join"></a>
## Let your friends in

**Before inviting players, [set up chat rules](moderation.md#before-you-invite-players).**
Atoll starts with no filter rules and ignores the Microsoft account's profanity
filter setting. Proxy chat is unsigned, so Minecraft's report screen has no
signed messages to attach. Tell players to use `/report <player> <reason>`
to reach your team.

1. Decide who may join. In Studio, open **Settings**, then **Joining**. At first
   everyone with the address can. [Who can join](who-can-join.md) shows how to
   let in only people you invite.
2. Go to the terminal and press Ctrl-C. Wait until Atoll has ended.
3. Start it again, now open to other computers. From source, run

   ```sh
   cargo run --locked -p atoll -- up --friends
   ```

   From an archive, run

   ```sh
   ./atoll up --friends
   ```

   This opens port 25565 for the game and port 8081 for resource packs. Studio
   stays on your computer.
4. Give your friends the address that ends with `in your home network`.

**It worked if a friend stands next to you in the lobby.** Friends who are not
in your home need one more step in your router: [Let your friends
in](friends.md).

## Open your first game

1. In Studio, open **Games** and choose **New game**.
2. Choose a template. In `parkour`, one player is enough.
3. Give the game a name and say how many players it needs.
4. Choose **Make the game**. Atoll builds the game and its map. Then bots play a
   test, which can take a few minutes.
5. When the page says **Tests passed, ready to open**, choose **Open to
   players** and confirm.
6. In the lobby, type `/play` and click the name of the game.

**It worked if you are in the waiting room of your game.** The round starts when
enough players are there. [Make a game](make-a-game.md) shows how to change it.

## Let a backup run

1. On **Home**, choose **Set up backups**.
2. Studio suggests a folder. If you have a second disk or a USB disk, use a
   folder there. Choose **Next**.
3. Choose **Save the recovery key** and put the file in a safe place, not on
   this computer. **Without it, nobody can open your backups.**
4. Tick **I can find it again** and choose **Next**.
5. Choose **Review settings**, then **Start backups**.

**It worked if you see Last backup** under **Settings**, **This installation**.
[Set up backups](backups.md) explains the rest.

## Stop and start again

Press Ctrl-C in the terminal and wait until Atoll has ended. The same command
starts it again, with your content, games and settings. The lobby itself is new
each time.

## What next

- [Invite somebody to help you](invite-helpers.md).
- [Give your network a name and a picture](server-list.md).
- [Install Atoll on a server](installation.md), so that it runs day and night.
- [Use Atoll in a terminal](terminal.md), also with another folder or port.
- [Connect an agent](../architecture/ai.md), such as an AI client.

If a step fails, look the message up in [Troubleshooting](troubleshooting.md).
