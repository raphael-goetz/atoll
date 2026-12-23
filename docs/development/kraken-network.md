# Network settings in Kraken

Use `atoll.network_settings` version 1 for a network's logical routes,
maintenance notices, scheduled events and feature flags. The control process
and every serving process use the same
[NetworkSettings](../../crates/atoll-kraken/src/builtin/network.rs) evaluator.

## Author a weekend event

On a running host, `kraken.schema.install_gameplay` installs this schema. A
route may then name any group ID, and the proxy refuses a group that does not
exist. To check the groups when an entry is saved, call
`catalog.register_group(group_id)?` for each trusted group in this network
before installing the [built-ins](kraken-presentations.md).
The generated schema records those IDs in `x-atoll-groups`. A payload cannot
declare its own trusted groups. Supply that catalog to the consumer compiler
too. Change the group catalog through a versioned schema migration. Player
capacity, backend readiness and live admission still belong to routing.

The [duel menu](kraken-interactions.md) refers to this policy as
`cnt_01J00000000000000000000008`. Replace the sample group ID with a
registered group and the message ID with
a localized [message](kraken-presentations.md) in the same release. Use
[the normal draft and review flow](kraken-operations.md).

```json
{
  "routes": {"duel": "grp_01J00000000000000000000001"},
  "maintenance": {
    "message": "cnt_01J00000000000000000000013",
    "allowed_roles": ["operator"],
    "starts_at": "2027-01-02T09:00:00Z",
    "ends_at": "2027-01-02T10:00:00Z"
  },
  "events": {
    "weekend_cup": {
      "route": "duel",
      "starts_at": "2027-01-02T10:00:00Z",
      "ends_at": "2027-01-02T18:00:00Z"
    }
  },
  "flags": {
    "spectating": {
      "starts_at": "2027-01-02T10:00:00Z",
      "rule": {"kind": "boolean", "enabled": true}
    },
    "new_arena": {
      "starts_at": "2027-01-02T10:00:00Z",
      "ends_at": "2027-01-02T18:00:00Z",
      "rule": {"kind": "percentage", "percent": 25}
    },
    "cup_preview": {
      "starts_at": "2027-01-02T09:00:00Z",
      "rule": {"kind": "roles", "roles": ["builder", "operator"]}
    }
  }
}
```

All intervals include the start and exclude the end. Timestamps specify
absolute instants with an explicit UTC offset. Flags can omit the end. Roles
are exact membership tests against the viewer's authenticated roles. Use
at most 64 distinct roles per list. An empty maintenance allowlist admits
nobody through this gate. A role-based flag needs at least one role.
Use up to 256 routes, 256 events and 256 flags. Names are 1–64 lowercase
ASCII letters, digits, underscores, dots or hyphens, excluding `.` and `..`.

## Evaluate a pinned snapshot

Pass the same explicit `Timestamp` to each check during an admission decision.
A cached snapshot still crosses scheduled boundaries during a disconnect,
subject to the host's policy freshness requirements.

- `settings.maintenance_message(now, &roles)` returns the message ID when
  maintenance blocks this viewer. Resolve it from the same immutable view.
- `settings.event_destination("weekend_cup", now)` returns the route's
  group only during the event. Route eligibility still needs a live check.
- `settings.flag_enabled("new_arena", now, player, &roles)` is false for
  missing or inactive flags. For a percentage, hash the bytes
  `atoll.flag.v1`, a zero byte, the UTF-8 flag name, a zero byte and the
  16 bytes of the Minecraft UUID in network order with BLAKE3. Read the
  first four digest bytes as an unsigned big-endian integer modulo 100.
  Enable buckets strictly below the whole percentage, from 0 to 100.
  Increasing the percentage keeps all previously enabled buckets.
  Renaming a flag assigns a new cohort.
