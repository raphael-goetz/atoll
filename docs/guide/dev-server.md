# Try changes on a development server

Start [Atoll](quickstart.md) and sign in as staff. The bundled node already
has the runtime. In the examples, replace the IDs, the process generation
and the viewer's Java UUID with your own values. Review each plan before
applying it.

## Start a session

Find the network with `network.list`. Run `template.list` for that network
and copy the ID of the `dev` template. On a new installation revision 1 is
an eight-player disposable flat world. Create one session with this input
to `group.create`.

```json
{
  "network_id": "<network>",
  "name": "workshop",
  "environment": "dev",
  "kind": "dev",
  "template_id": "<template>",
  "revision": 1,
  "follow": "dev"
}
```

Only the non-production environment named `dev` accepts this group.
A host shared with production is supported only with enforced kernel filesystem isolation and delegated cgroup v2 limits for CPU, memory and process counts.
`follow` selects the Kraken environment to track. Omit it to use the
template's release. For lasting world edits, use `template.publish` to
publish a revision with `world` set to `writable` and omit `follow`.

A session without match slots takes most releases while it runs, and your
players stay connected. [Some changes](../architecture/content-delivery.md#which-changes-are-live)
start a new server. A session with match slots always gets a new server, and
its current matches finish on the old one.

Use `group.get` and `instance.list` to find the group, ready instance and
generation. Route a test hostname to this group in `routing.policy.publish`,
preserving the other rules. Join through the proxy. The management commands
below use the existing server link. They never require a public debug port.

## See what the server sees

The developer and admin roles include `dev.debug`. In a staff session, read
`viewers` from `dev.profile.get` and choose the connection number that
appeared when the viewer joined. The list shows up to 256 Java logins.

```sh
atoll ops call dev.overlay.set --review --input \
  '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1,"connection":17,"enabled":true}'
```

Only that player sees the outlines. Lime shows interaction areas, orange
shows collision shapes, and light blue marks map regions. Move closer to
inspect nearby actors, furniture and custom blocks. The action bar shows
tick time, entity and chunk counts, resident memory where available, the
release suffix and the viewer's game build prefix. Set `enabled` to
`false` with the same connection number to clear it. A reconnect clears it
and assigns a new number. Delayed commands for the old login are refused.

## Find slow ticks

Use the same four target fields for every command. Wait for
`dev.profile.get` to report the returned `sequence` and check `accepted`
before sending another command.

```sh
atoll ops call dev.profile.start --review --input \
  '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1,"seconds":15}'
atoll ops call dev.profile.get --input \
  '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1}'
atoll ops call dev.profile.stop --review --input \
  '{"network_id":"<network>","group_id":"<group>","instance_id":"<instance>","generation":1}'
```

Choose 1–60 seconds. A capture stops at the requested time or 1,200 ticks,
whichever comes first. Use `dev.profile.stop` to finish early. Fetch the
summary again for the final tick count, missed deadlines and mean and peak
times in nanoseconds. Systems appear in descending order of mean time.
The next capture replaces this one.

To try a pushed game on a match server, see
[Reload a game](make-a-game.md#try-a-build-without-restarting-the-server).
Use `group.scale` with zero replicas to close a fixed session, or leave
it empty for 30 minutes. `group.scale` closes an empty session at once. One
with players, a reserved seat or a waiting match command stays until it has
been empty that long. Set `dev_idle_seconds` in `group.create` or
`group.scaling.set` to choose 1–86,400 seconds. Check `group.scaling.plan`
for the reason and target. Capacity returns after the node confirms exit.
Set the fixed count back to one to start again.
