# Restart without losing players

At the end, a server runs fresh, and players could stay on the network. You need
the role **Administrator**. New content needs no restart:
[publish it](publish-content.md).

## Restart one server

1. In Studio, open **Servers** and choose the server.
2. Choose **Restart** and read what will happen.
3. Confirm with **Restart**.

| The server | What players notice |
| --- | --- |
| A lobby | A new lobby starts first. Players move over, then the old one stops. |
| A game | Players finish their round before the old server stops. |
| A world that players change | Atoll saves the world and restarts the server. Players may have to reconnect. |

A new server needs room next to the old one. If there is none, see
[More servers on one machine](publish-content.md#more-servers-on-one-machine).

## Restart all of Atoll

This disconnects everybody, because the part that holds the connections of the
players restarts too. Do it when nobody plays.

1. Let running rounds end.
2. Press Ctrl-C and start `atoll up` again, or run
   `sudo systemctl restart atoll.service`.
3. Wait for `Atoll is ready`. Players can join again.

Atoll saves the worlds before it stops.
