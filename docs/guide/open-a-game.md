# Let players in

You'll open a tested game, join it from the lobby and check which version
players get. The examples use a Capture game with the key `hill`.

**You need** [a game that passed its tests](make-a-game.md) and permission
to open it. Use **Owner** if the network needs production approval.

## Open a waiting room

1. In Studio, open **Games** and select your game.
2. Choose **Open to players**.
3. Review the player limits and address. Confirm with **Open to players**.
4. In Minecraft, type `/play hill`. Substitute your own game key.

**It worked if you see the waiting room or a round starts.** The first
players may have to wait for a server to start. Each party member joins
separately. Use `/cancel` to leave the line.

## Check the release

Kraken manages your content releases. The `game.launch` command opens
the newest publication of the game that Kraken hasn't withdrawn. Newer edits stay in the draft. The published build, map, light
setting and content must still match a passing test on this version of
Atoll. If a kit uses custom items, build and publish the Java pack for
that release first.

Check the release ID in the plan. The plan warns you when it skips a
withdrawn publication. You can open a release that is **still on trial**.
The plan shows `on_trial: true` and explains the risk. If Kraken withdraws
the release, the lobby stops sending players to it, but the game's own
address still leads to servers running that release. Launch another release
to replace it. If the trial ends before you apply the plan, make a new plan.

## Connect the lobby

For `hill`, the first launch creates the arena group `play-hill` in the
lobby's environment. With several lobbies, choose one in `queue.settings.set`.
Launch uses the configured lobby or the group named `lobby`, then falls back
to the one environment shared by all lobbies.

As soon as the game is open, players reach it with `/play hill` from
[any lobby or game](lobby.md) once their current round is over. They read the `name` that the game had when you
opened it, without formatting codes and cut after 32 characters. The plan of
`game.launch` shows this name. A later change of it stays private until you open
the game again.

The result includes a **group ID** and a waiting room address. In the
[menu editor](menu-actions.md#choose-the-buttons-yourself), choose the game by name.
Players can click in the lobby, wait, play and click again after the round.
For a direct connection, point a host at the proxy and set that host in
`queue.settings.set`. Read the existing policy with `queue.settings.get`
first. [Keep all other rooms](lobby.md#turn-the-commands-or-the-line-off)
when you save it. The default `play-hill.localhost` is for local play.

## Set the room size and countdown

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

[Sign in at the terminal](terminal.md#sign-in-and-run-an-operation). Replace
`<id>` with the network ID from `atoll ops call network.directory`.

A new room uses the game's minimum and maximum player counts. The countdown
lasts five seconds for Ghost House and two seconds for other games.
A full room starts immediately. Choose a smaller
group of players within the published limits or a countdown of 0 to 3,600
seconds. This example starts two servers and gives each round 2 to 4 players.

```sh
atoll ops call game.launch --review --scope '{"network":"<id>"}' \
  --input '{"key":"hill","room":{"minimum":2,"capacity":4,"countdown_seconds":10},"replicas":2}'
```

Managed rooms take up to 16 players per round. The plan shows the separate
line limit as `queue_depth`. A launch leaves room for four rounds or 32
players, whichever is larger. Each party member joins the line separately.
The bundled proxy supplies neither ratings nor latency measurements, so
remove filters that require them before saving a room.

Each arena server runs one round at a time. The first launch starts one
server by default. Set `replicas` to 0 to start one on demand. Check
`placement.blocked` in the plan and `blocked` in the answer. A sleeping
group can keep its address even when no node can start a server for the
first players.

Later launches keep the room host and, if you omit `replicas`, the group's
scaling policy. Atoll remembers the countdown and custom room sizes
that still fit. Limits that matched the old game's defaults follow the new
defaults. A smaller game can shrink the room. Check the proposed `room`
against `previous_room` before you confirm. To change room rules, wait
until the room has no tickets left.

## If a replacement cannot start

Matches already running can finish on the previous build. Its room and
scaling policy stay in effect until the replacement passes its checks.
If replacement fails, automatic recovery skips withdrawn releases. If no
eligible earlier arena can start, recovery stops and tells you to use
`game.launch`.

Launch needs the same grants as deployment. Setting `replicas` also needs
`network.scale`, even when you set it to zero. Include `secrets` on each
launch that needs them. In Studio, use **Settings** → **Developer console** to supply these names. Production
requires confirmation with `ops.production`. Changing shared queue settings
also requires it when any environment in the network is marked production.

## Go back to an earlier version

With `network.read`, `game.get` shows the current revision, content release
and state under `development` and `live`. A development build can run without
a content release. The top-level `release_id` is the latest publication, so it
can differ from `live.release_id`. To go back, run `game.launch` with
`{"key":"hill","release":"<earlier release ID>"}`. You cannot open a withdrawn
release by naming it, even to go back. If all the recorded publications were
withdrawn, test and publish again. The same group and lobby route stay in
use. Atoll remembers the last 20 published game definitions.

If an older installation already removed the release, restore it from a
backup. If only the test evidence is missing, run `game.test` with the
same entries, component, permissions and test scenario. A failed test of
that exact version blocks launch until it passes again.

## Try a development build

In **More actions**, choose **Try it yourself** to start a separate copy.
This doesn't replace the game that players join with `/play`.

`game.rollback` rolls back development only. By default it selects the
build before the one the group serves. If the serving revision has fallen
out of the last 20 deployments, choose a `revision` from the builds in
`game.get`. Failed rollout attempts also appear in that history.

The first [Ghost House](ghost-house.md) development deployment includes a test room.
For other templates you can set up a [test room by hand](../architecture/game-host.md#delivery-and-durable-results)
using the top-level `group_id` from `game.get`.

New development groups use the `dev` server settings. Players in a match are in Survival
there, as on an `arena` server, and nothing spawns unless the game does it.
Outside a match they are in Creative. Redstone, water and light can
[differ from an arena](../architecture/distros.md#development-sessions).

For dark rooms and lamps that light up when the game changes a block, choose
**Light** → **As on the map** in Studio or set `"dynamic_light": true` in the
`values` of `game.scaffold`. Test and deploy the game again. The bot arena
follows this setting too. Ghost House selects it by default. Other templates
start with **Always bright**. Dev already uses [the map's light](../architecture/distros.md#dynamic-lighting).
Without a map or any saved overworld chunks, a match stays bright on both
Arena and Dev, whichever option you choose.
A lit match loads the whole map before anyone joins. Keep all stored overworld
chunks within a **24 by 24 chunk** rectangle. Gaps and distant edits count
toward the limit. The deployment plan checks the selected revision.

The scaffolder refuses to deploy when the environment `dev` is marked as
production. An idle server stops after 30 minutes by default. With a managed
test room, join its address to wake the game. While the group sleeps,
`game.get` shows `waiting`. If you deploy again while it sleeps, the next
visitor starts the new build.

Without a managed room, use `group.scale` with `replicas` set to 1 to try
the game again. If an older group stopped at a fixed count of zero, use
the same command once to reopen it. Deploying a build preserves that
zero. See [Development sessions](../architecture/autoscaling.md#development-sessions).

If a server is running, a deployment or rollback starts the new server beside it.
`atoll up` reserves ports for several servers automatically. If you see
`Placement blocked`, check the reason before retrying. A replacement needs
a free port and room for its startup CPU and memory while the old server
is still running. Use `network.resources.set` or `node.resources.set`
to change the limits and `node.ports.set` to add ports while the
network runs. At the next start you can also
add a range with `atoll up --game-ports 25600-25631`. See
[More servers on one machine](machine-limits.md).

## On the command line

Use these steps for a new game. REST and MCP clients use the same operation
names. [Sign in at the terminal](terminal.md#sign-in-and-run-an-operation).
Replace `<id>` with your network ID from `atoll ops call network.directory`.
Run one command at a time. Review each plan before typing `apply`.

1. List the templates.

   ```sh
   atoll ops call game.template.list --scope '{"network":"<id>"}'
   ```

2. Create a Capture game called Hill.

   ```sh
   atoll ops call game.scaffold --review --scope '{"network":"<id>"}' --input \
     '{"template":"capture","key":"hill","name":"Hill","values":{"numbers":{"target":5}}}'
   ```

3. Start the test. In the plan, look for `candidate`. It describes the
   version you want to test, including the code, map and bot instructions.

   ```sh
   atoll ops call game.test --review --input '{"key":"hill"}' \
     --scope '{"network":"<id>"}'
   ```

4. Replace `<job>` with the `job_id` from the reply. Check on that job.

   ```sh
   atoll ops call job.get --input '{"job_id":"<job>"}' \
     --scope '{"network":"<id>"}'
   ```

   If `state` is `queued` or `running`, wait and repeat `job.get`.
   Stop if it's `cancelled` or `failed`. For a failure, read `diagnostic`.
   Continue only when `state` is `committed`. Atoll has saved a report,
   even if the game failed a check.

5. Read the latest report. Before the job finishes, this command can
   show an older report or none at all.

   ```sh
   atoll ops call game.report --input '{"key":"hill"}' \
     --scope '{"network":"<id>"}'
   ```

6. Check the game as it is now.

   ```sh
   atoll ops call game.get --input '{"key":"hill"}' \
     --scope '{"network":"<id>"}'
   ```

   Compare `report.candidate` from `game.report` with `candidate` in
   both the test plan and `game.get`. All three must match. Look for
   `"passed": true` in `game.report` and `"releasable": true` in `game.get`.
   If either check fails or the version changed, read `report.levels`
   and `blocked_by`, fix the problem and start again at step 3.

7. Optional. Start a separate copy for development.

   ```sh
   atoll ops call game.deploy --review --input '{"key":"hill"}' \
     --scope '{"network":"<id>"}'
   ```

8. Publish the tested version.

   ```sh
   atoll ops call game.publish --review --input '{"key":"hill"}' \
     --scope '{"network":"<id>"}'
   ```

9. Check the release ID in the plan before opening it to players.

   ```sh
   atoll ops call game.launch --review --input '{"key":"hill"}' \
     --scope '{"network":"<id>"}'
   ```

Values you leave out are the template's own, also when you scaffold the same
key again. `game.get` shows the values, problems, reports, builds and servers.
With an agent or API token, `game.scaffold`, `game.build.push`, `game.deploy`,
`game.launch`, `game.reload` and `game.rollback` stop at the plan until a
staff session confirms it with `plan.approve`. A draft made with a token also
needs the approval of a person before it is published.

To restore an older release, or to change a kit or an item of a game in another
Kraken draft, test the game with `"draft_id"` set to that draft. After an
update of Atoll, a game needs a new test before its next change is published.

## Next

- [Lead players to your games](lobby.md) explains the commands players can use.
- [Make a lobby menu](menu-actions.md) uses the group ID from the launch.
- [Run more servers](machine-limits.md) helps when a replacement needs more space.
