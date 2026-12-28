# Try changes on a development server

At the end, you have a private server where you can try content, see hidden
shapes in the world and find out what makes a server slow. You need the role
**Developer** or **Administrator**, and a network [started with
`atoll up`](quickstart.md).

Do not add this server to the machine of your live network. [Development
sessions](../architecture/distros.md#development-sessions) says what such a
machine would need.

## Add the server

1. In Studio, open **Servers**, then **Add servers**.
2. Choose **Development**.
3. Give it a name, such as `workshop`, and choose how many players can join.
4. Read what will happen and confirm each step.

The server starts now. It stops after 30 minutes without players. **What you
build there is gone when it stops.** To build something that stays, use [Build
in the game](building.md).

## Prepare the command line

The next parts need a terminal. Sign in with your own name. Without `--handle`
you sign in as `owner`.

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

   **Keep all rules from step 1 below yours, above all `default`. Without
   `default`, nobody can join the network.** The first rule that fits decides.
3. Connect Minecraft to `workshop.localhost`. This works on the computer that
   runs Atoll. Elsewhere, use a name in the rule that leads to that machine in
   DNS.

If the network has a live environment, only an **Owner** can save the rules.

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

To try a new version of a game while the server runs, see [Try a
build](make-a-game.md#try-a-build-without-restarting-the-server). [Development
sessions](../architecture/distros.md#development-sessions) has the limits and
the details.
