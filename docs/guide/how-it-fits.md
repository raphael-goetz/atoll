# How Atoll fits together

Your friend joins one Minecraft address, plays a round of parkour and comes
back to the lobby. Follow that trip in Studio to see which servers run on
your computer, what your friend downloads and what you keep after a restart.

**You need** [Atoll on your computer](quickstart.md), the owner account and
Minecraft Java Edition 26.4.1. You can try the trip on your own.

## Start in the lobby

1. Run `atoll up`. When Atoll is ready, open the Studio address printed in
   the terminal. By default it's `http://127.0.0.1:8080/`.
2. Sign in and look at **Home**. Your first server is the lobby. Join
   `127.0.0.1:25565` in Minecraft and you'll land on a stone platform.
3. Open **Servers**. You'll see the lobby here too. A game gets its own
   server when you open it to players.

One computer does all this. The **control plane** keeps track of which
servers you want running. A program called the **node** starts each server
as a separate process and checks how it's doing. Studio lets you change
what runs and see the result. You can close the browser and keep playing.
Leave the terminal open.

## Follow a friend into a game

1. In **Games**, choose **New game**. Pick **Parkour**, give it a name and
   let one player start a round. Choose **Make the game**. Once the bots
   pass their test, choose **Open to players** and confirm.
2. In **Settings**, open **Joining** and decide who may come in. By
   default, only your computer can connect. [Let your friends in](friends.md)
   explains how to restart with `--friends` and which address to share.
3. Watch **Players** as your friend joins. The **proxy** answers at the
   address you shared. It checks their Minecraft account and sends them
   to the lobby.
4. Ask your friend to type `/play` and click the game's name. They enter
   its waiting room. Once enough players have joined and a server is ready,
   the proxy moves them into the game. After the round they return to the
   lobby. They never have to enter a second address.

## Make a map or an item

**Maps** holds the places you build. You can start with an empty sky,
upload a world or copy a saved map to try a different course.

In **Content**, you can make a trophy to give to the winner. Atoll's
content system, Kraken, saves your edits in a draft. Players see no change
while you work. Publishing turns the reviewed changes into a fixed version
called a release. If you give the trophy a custom model and texture,
Atoll builds them into a resource pack that players download.

The starting lobby follows **Development** (`dev`). Publishing there can
change what your friends see in the lobby.

## Keep your work

Atoll stores your data in `~/.atoll/control` by default. On **Home**, choose
**Set up backups**. Keep the recovery key somewhere safe on another device.

An encrypted backup includes accounts, settings, content, saved maps and
the last completed save of each persistent world on this computer. By
default, a running survival server tries to save its world every 15 minutes.
Changes since that save can be lost. Save any open building projects too.
Only saved versions go into the backup.

**It worked if your friend can play a round and return to the lobby at the
same address.**

## Next

- [Make a game](make-a-game.md) and change the rules.
- [Make a lobby menu](menu-actions.md) so friends can click to play.
- [Set up backups](backups.md) and check your first copy.
