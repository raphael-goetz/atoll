# Atoll pitch deck

A talk in 13 slides for people who run a Minecraft network or had to close one, as of 26 December 2026.

**[Open the slides as a PDF](atoll-pitch-deck.pdf)**

The measured numbers come from the [benchmarks](../docs/architecture/benchmarks.md) and the
[cost comparison](../docs/architecture/costs.md). The contact line on the last slide is still a placeholder.
Below are all slides with what to say about them.

## 1. Make Minecraft networks affordable again

![Slide 1: Make Minecraft networks affordable again](slides/01-cover.webp)

Atoll is for people who run a Minecraft network, or had to close one. In the next minutes: why good networks
close, what Atoll does about it, what we measured, and what we need from you.

## 2. Good networks close over their hosting bill

![Slide 2: Good networks close over their hosting bill](slides/02-problem.webp)

Every Java server keeps memory for its own heap. Spare servers multiply that across all game modes, and a
cluster has to reserve the memory even when nobody plays. So the bill stays high between two busy evenings.
The three parts add up to 642.75 GiB. We know what the servers reserved, not what they really used.

## 3. One command starts a whole network

![Slide 3: One command starts a whole network](slides/03-answer.webp)

The output on the left is shortened. The platform is written in Rust and ships as one executable for Linux and
macOS. The 255 MiB cover the control plane, the API, Studio, the proxy, the waiting room and the node, five
minutes after the start. It is one measurement; our limit is 256 MiB.

## 4. One program covers the whole job

![Slide 4: One program covers the whole job](slides/04-parts.webp)

Today a team puts this together from a server, a proxy, a dozen plugins, a panel, a website and a ticket bot,
and keeps all of them compatible. In Atoll the parts know each other: a release of new content reaches the
servers, the resource pack and the web app at the same time.

## 5. New mobs and items arrive without a mod

![Slide 5: New mobs and items arrive without a mod](slides/05-content.webp)

The picture shows our own sample model. A few kinds of change, such as a new custom block or a scene, still
start a new server, and Studio says so before you publish. If a pack cannot be built, the old release stays in
place.

## 6. Bots play every game before players do

![Slide 6: Bots play every game before players do](slides/06-games.webp)

In the picture red wins the test round after 55 ticks, and the case where nobody wins was tried as well. A
game is a WebAssembly component, so a faulty game cannot take the server’s files or network with it.

## 7. Players reach staff from inside the game

![Slide 7: Players reach staff from inside the game](slides/07-support.webp)

The conversation survives a server switch, because it belongs to the network and not to one server. Staff
notes stay invisible to the player. Player data can be exported and erased, and old records expire by
themselves. Owners can [let banned players appeal](../docs/guide/ban-appeals.md)
on a separate web page using a code from the game.

## 8. AI proposes a change, a person approves it

![Slide 8: AI proposes a change, a person approves it](slides/08-ai.webp)

Everything that Studio can do is an operation with defined inputs, rights and risk. That is why an agent needs
no special access: it gets a token with limited rights, and a risky step stops until a person confirms. We
tried the connection with Claude Code and Codex as real clients.

## 9. Atoll used less than half of Paper’s CPU time

![Slide 9: Atoll used less than half of Paper’s CPU time](slides/09-speed.webp)

Both sides ran on the same computer with the same bots, the same view distance of 4 and flat worlds. It is one
round, so small differences mean nothing, but this one is a factor of two. We do not compare memory, because
Java takes its whole heap at the start and the number would only show our setting. With 20 players Paper’s
ticks were even shorter than ours. All raw data is in the project.

Later rounds asked how many players the same small network holds on two CPU threads. Atoll kept 20 ticks per
second with 200 bots. Velocity with two Paper servers kept them with 100, was too slow with 150 and almost stood
still with 200. The [measurements](../docs/architecture/performance.md#the-same-network-on-two-cpu-threads) also
say what was not equal. The slide does not show them yet.

## 10. 400 test players ran on 4 CPU threads

![Slide 10: 400 test players ran on 4 CPU threads](slides/10-scale.webp)

The players were bots: 32 fought in the arenas, two waited for a match, and the others walked, chatted and
changed servers. The computer was a desktop with fast cores. A small rented server will carry fewer players,
and we have not measured one yet.

## 11. 200 players fit the size of a €12 server

![Slide 11: 200 players fit the size of a €12 server](slides/11-cost.webp)

The network is a lobby, two arenas and a survival server. The left side is what we measured on a desktop
computer. The right side is a calculation from our CPU comparison and the memory that Paper’s own guide
suggests. Atoll itself costs nothing: no licence fee, no paid add-on and no subscription. You pay for the
machine, the traffic and the electricity.

## 12. What works in the pre-alpha

![Slide 12: The platform is built, a real network comes next](slides/12-status.webp)

The [load tests](../docs/architecture/benchmarks.md#the-network) used bots on a desktop computer.
Java plugin support is outside the project's scope. Teams that rely on Bukkit plugins would need to
rebuild those features with Atoll's content tools or [game SDK](../crates/atoll-game-sdk/).

The slide predates the [licensing decision](../docs/adr/0012-licensing.md).
Use the [current status](../docs/STATUS.md) when presenting it.

## 13. Bring your network

![Slide 13: Bring your network](slides/13-ask.webp)

Close with one concrete next step for the people in the room: which lobby or which game mode could move first,
and when? Replace the contact line before you show this slide.
