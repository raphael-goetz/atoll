# Restart a server

You'll replace a server and see what happens to its players. You can
restart a group without shutting down the whole network.

**You need** an **Administrator** or **Owner** account. For content changes,
[publish the change](publish-content.md#publish-it) first. Atoll handles any
replacement it needs.

## Restart one server

1. Under **Servers**, choose the group you want to restart.
2. Choose **Restart**.
3. Check the number of copies and players affected. This applies to every
   copy in the group.
4. Confirm with **Restart**. If the numbers or warnings change, review
   them again.
5. Watch the group until its new copies are ready.

**It worked if the replacement is running and players can join it.** A
saved version alone doesn't mean the restart happened. If Studio didn't
receive a reply, choose **Try again** to check the same request.

| The server | What players notice |
| --- | --- |
| A lobby | A new lobby starts first. Players move over, then the old one stops. |
| A game | Players finish their round before the old server stops. |
| A world that players change | Atoll saves the world and restarts the server. Players may have to reconnect. |

Atoll replaces read-only copies one at a time. Each replacement needs
room beside the old copy. Writable worlds restart in place. If there isn't
room, see
[Run more servers on one machine](machine-limits.md).

## Restart all of Atoll

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

This disconnects everybody, because the part that holds the connections of the
players restarts too. Do it when nobody plays.

1. Let running rounds end.
2. Press Ctrl-C and start `atoll up` again, or run
   `sudo systemctl restart atoll.service`.
3. Wait for `Atoll is ready`. Players can join again.

Let shutdown finish so Atoll can save writable worlds. Check the log for
save failures before you restart.

## When a server stops by itself

Atoll starts it again, up to three times. Once it has run for ten minutes
without a break, it has all three tries again. If it stays down, open it
under **Servers**, read the reason and choose **Start it again**.

## Next

- [Run more servers](machine-limits.md) helps you make room for a replacement.
- [Update Atoll](upgrades.md) covers changing the installed program.
