# Try Atoll on your computer

You'll start a Minecraft lobby, join it and see yourself in Studio, the web app
where you run your server. Only your computer can join until you open it to friends.

**You need** Linux or macOS and your own Minecraft Java Edition 26.4.1 account.
To build from source, you'll also need the tools below.

> **Careful.** Atoll is pre-alpha. Start with a fresh world and read the
> [known issues](../STATUS.md#known-issues-and-follow-ups) before moving anything you value.

## Start from source

Already have an archive? [Start from that file](#start-from-an-archive) instead.

1. Open a terminal. This is the window where you type commands.
2. Install a C compiler and linker. These tools help Rust turn the
   source files into a program. Use the command for your computer.

   | System | Command |
   |---|---|
   | macOS | `xcode-select --install` |
   | Debian or Ubuntu | `sudo apt install build-essential` |
   | Fedora | `sudo dnf install gcc binutils glibc-devel` |

3. Install Git and [Rust with rustup](https://rustup.rs/). Open a new
   terminal after installing Rust.

   The next step runs `cargo xtask studio`. It checks for a tool called
   `wasm-bindgen` in `~/.cargo/bin`, the Cargo tools folder in your home
   folder. If the version in `Cargo.lock` is missing, it installs that
   version from `wasm-bindgen-cli`. This can replace another version.

4. Copy the following lines into the terminal. They download Atoll, open its folder,
   build Studio and the game templates, then start the server.

   ```sh
   git clone https://github.com/raphael-goetz/atoll
   cd atoll
   cargo xtask studio
   cargo xtask games
   cargo run --locked -p atoll -- up
   ```

5. Wait for the password prompt. The first build also downloads
   [server data](../../crates/atoll-server/README.md#build-inputs-and-offline-test).

Leave the window open and [join your lobby](#stand-in-your-own-lobby).
Next time, run only the last line. This build doesn't install an `atoll`
command. Studio and the guide use that short name.

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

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

1. At the first prompt, type a password of at least 12 characters for Studio.
   Nothing appears as you type.
2. Type it again. Keep the terminal open. Look for these lines.

   ```text
   Atoll is ready.

     Studio     http://127.0.0.1:8080/, sign in as owner
     Minecraft  127.0.0.1:25565, with Java Edition 26.4.1

   Press Ctrl-C to stop.
   ```

3. In Minecraft, open **Multiplayer** and choose **Direct Connection**.
4. Join `127.0.0.1:25565`.
5. In your browser, open `http://127.0.0.1:8080/`.
6. Sign in as `owner` with the password you just chose.

**It worked if you stand on a stone platform and Home shows you online.**
This is your lobby. If you step off the edge, Atoll puts you back.

![Studio Home showing a help request, a report, a backup reminder and player counts](../../crates/atoll-site/pictures/studio-home.webp)

This example has 13 players online. On a new server, look for your own count below the reminders.

## Open your first game

1. In Studio, go to **Games** and choose **New game**.
2. **Parkour** is already picked. You can play it alone.
3. Choose **Next: name it** and give your course a name.
4. Choose **Next: who plays** and set **Players needed** to 1.
5. Choose **Make the game**. Test players called bots try the course.
6. When you see **Tests passed, ready to open**, choose **Open to players**.
7. Check the game details and confirm.
8. In Minecraft, type `/play` and click your game's name.

**It worked if you reach the course.** See [Make a game](make-a-game.md)
if a check fails.

<a id="let-friends-join"></a>
## Let your friends in

> **Careful.** Anyone with the address can join by default. There are no chat
> filter rules at first. Proxy chat is unsigned, so Minecraft's report screen
> has no signed messages to attach. Tell players to use `/report <player> <reason>`.

1. [Set up chat rules](moderation.md#before-you-invite-players). Atoll ignores
   the Microsoft account's profanity filter setting.
2. [Choose who can join](who-can-join.md) in **Settings** under **Joining**.
3. [Restart with friends enabled](friends.md). Share the game address, never
   your Studio password.

## Protect your work

1. On **Home**, choose **Set up backups**.
2. Follow [Set up backups](backups.md) to save the recovery key away from this
   computer and check the first backup.

## Stop and start again

Press Ctrl-C in the terminal. Wait for Atoll to finish before you run the
start command again in the same folder. Your games, content and settings stay.
The lobby starts fresh.

If you never see **Atoll is ready.**, find the message in
[Troubleshooting](troubleshooting.md). If Minecraft refuses the connection,
check the Java Edition version and use the Minecraft address in the terminal.

## Next

- [How Atoll fits together](how-it-fits.md) explains what runs on your computer.
- [Let your friends in](friends.md) shows which address to share.
- [Let Bedrock players join](let-bedrock-players-join.md) opens a separate port for phones, tablets and Windows.
- [Install Atoll on a server](installation.md) keeps the game running when your computer is off.
