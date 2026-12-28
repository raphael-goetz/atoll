# Try changes on a development server

At the end, you have a private server where you can try content, see hidden
shapes in the world and find out what makes a server slow. You need the role
**Developer** or **Administrator**, and a network
[started with `atoll up`](quickstart.md).

## Add the server

1. In Studio, open **Servers**, then **Add servers**.
2. Choose **Development**.
3. Give it a name, such as `workshop`, and choose how many players can join.
4. Read what will happen and confirm each step.

The server starts now. It stops after 30 minutes without players.

To let it always use the newest content of the environment `dev`, sign in on the
command line and run this. `group.list` shows the ID of the server group.

```sh
atoll auth login
atoll ops call group.list --input '{"network_id":"<network>"}'
atoll ops call group.content.set --review --input \
  '{"network_id":"<network>","group_id":"<group>","follow":"dev"}'
```

Most published content then appears while you play.
[Some changes](../architecture/content-delivery.md#which-changes-are-live) start
a new server.

## Join it

Give the server an address of its own. Read the rules with `routing.policy.get`,
add one that sends a host name to this server group, and save all of them with
`routing.policy.publish`. Then connect Minecraft to that name.

## See what the server sees

You see outlines that nobody else sees: areas you can click in lime, solid
shapes in orange, regions of the map in light blue. A line above the hotbar shows
the tick time, the number of creatures and the memory.

1. Join the development server.
2. Find the ID and the generation of the running server.

   ```sh
   atoll ops call instance.list --input '{"network_id":"<network>"}'
   ```

3. Find your connection number under `viewers`.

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

It closes by itself when nobody has played for 30 minutes. To close an empty
server at once, run this. With 1 in place of 0 it starts again.

```sh
atoll ops call group.scale --review --input \
  '{"network_id":"<network>","group_id":"<group>","replicas":0}'
```

To try a new version of a game while the server runs, see
[Try a build](make-a-game.md#try-a-build-without-restarting-the-server).
[Development sessions](../architecture/distros.md#development-sessions) has the limits and the
details.
