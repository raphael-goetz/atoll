# Try changes on a development server

You'll start a temporary server, connect to it by name and see which
parts of the game take the most time.

**You need** a [running test network](quickstart.md) and a **Developer**,
**Administrator** or **Owner** account. If Studio needs new server settings,
you may need an administrator to publish them.

> **Careful.** Use a separate machine from your live network. Anyone who
> can join this network and use the new address may reach the server.
> The server discards building work when it stops. For lasting changes,
> use a [build project](building.md).

## Add the server

1. Open **Servers** → **Add servers**.
2. Select **Development**.
3. Choose **Name it**.
4. Enter `workshop` under **Server name**. If asked, choose the test
   environment under **Where should it run?**.
5. Choose **Choose how many players**.
6. Enter the number of people you want to test with.
7. Choose **What will happen**.
8. Check each step and confirm it. If you lose the connection, reopen
   **Add servers** and check what's already saved.

The server starts now. It stops after 30 minutes without players by default.

## Prepare the command line

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

In [a terminal](terminal.md), replace `your-sign-in-name` with your own
sign-in name. Without `--handle` you sign in as `owner`. Run one command at
a time. Replace `<network>` before you run the third one.

```sh
atoll auth login --handle your-sign-in-name
atoll ops call network.list
atoll ops call group.list --input '{"network_id":"<network>"}'
```

- The second command shows the ID of the network, which replaces `<network>` on
  this page. If it is refused, ask the owner for the ID.
- The third one shows the ID of the server, which replaces `<group>`.
- If your role is for one network only, add `--scope '{"network":"<network>"}'`
  to every `atoll ops call`.

## Always use the newest content

Run this to let the server follow the environment `dev`.

```sh
atoll ops call group.content.set --review --input \
  '{"network_id":"<network>","group_id":"<group>","follow":"dev"}'
```

Most published content then appears while you play. [Some
changes](../architecture/content-delivery.md#which-changes-are-live) start a new
server.

## Join it

Give the server an address of its own. The rules of the network say which
address leads to which server.

1. Read the rules. Note the `revision` and copy everything under `rules`.

   ```sh
   atoll ops call routing.policy.get --input '{"network_id":"<network>"}'
   ```

2. Save them again with your new rule **first**. This example fits a network
   that has only the rule `default`. Replace the 0 with your `revision`.

   ```sh
   atoll ops call routing.policy.publish --review --input \
     '{"network_id":"<network>","expected_revision":0,"policy":{"rules":[
       {"name":"workshop","when":{"host":"workshop.localhost"},"group":"<group>"},
       {"name":"default"}]}}'
   ```

   > **Careful.** This replaces the entire list. Keep all your old rules
   > below the new one. The first match wins. If you remove the fallback
   > rule, players whose address matches no rule can't join.
3. Connect Minecraft to `workshop.localhost`. This works on the computer that
   runs Atoll. Elsewhere, use a name in the rule that leads to that machine in
   DNS.

**It worked if `workshop.localhost` takes you to the test server and the
usual address still takes you to the lobby.** If the policy has changed,
read it again before retrying. A live environment requires **Owner** confirmation.

## See what the server sees

You see outlines that nobody else sees: areas you can click in lime, solid
shapes in orange, regions of the map in light blue. A line above the hotbar
shows the tick time, the number of creatures and the memory.

1. Join the development server.
2. Find the `id` and the `generation` of the running server. The generation
   counts how often this server was replaced.

   ```sh
   atoll ops call instance.list --input '{"network_id":"<network>"}'
   ```

3. Find your connection number under `viewers`. With several players, yours is
   the one that appears when you join. Here and below, replace `1` with the
   generation from step 2.

   ```sh
   atoll ops call dev.profile.get --input \
     '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1}'
   ```

4. Switch the outlines on. Replace `17` with your number.

   ```sh
   atoll ops call dev.overlay.set --review --input \
     '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1,"connection":17,"enabled":true}'
   ```

Move closer to see the outlines of creatures, furniture and blocks. Run the same
command with `"enabled":false` to switch them off. After you join again you have
a new number.

## Find out what is slow

1. Measure for 15 seconds. You can choose 1 to 60.

   ```sh
   atoll ops call dev.profile.start --review --input \
     '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1,"seconds":15}'
   ```

2. Read the result with `dev.profile.get`, as above. The slowest part of the
   server comes first. Times are in nanoseconds.

The next measurement replaces this one. `dev.profile.stop` ends one early.

## Close the server

It closes by itself when nobody has played for 30 minutes. You can [change this
time](../architecture/autoscaling.md#development-sessions). To close an empty
server at once, run this. With 1 in place of 0 it starts again.

```sh
atoll ops call group.scale --review --input \
  '{"network_id":"<network>","group_id":"<group>","replicas":0}'
```

If a new measurement fails, check the instance ID and generation again.
A replacement server has a different identity.

## Next

- [Reload a game build](game-rules.md#try-a-build-without-restarting-the-server) tries new rules without a server restart.
- [Test with bots](test-bots.md) adds players to an isolated local test.
- [Development sessions](../architecture/distros.md#development-sessions) explains how temporary servers differ from arenas.
