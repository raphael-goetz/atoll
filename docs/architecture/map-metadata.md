# Map metadata for Studio

The wire contract lives in [OpenAPI](../api/openapi.json) under `map.metadata`, `map.metadata.update` and `map.metadata.validate`. [The Rust model](../../crates/atoll-world/src/metadata.rs) provides `MapMetadata::schema()` and `MapMetadata::validate()`. Browser clients use the operation schemas so they do not have to link the native world store.

## Open, edit and save

1. Call `map.metadata` with `map` and `branch`. Save both the returned `revision` and the complete `metadata` object. The revision is a BLAKE3 manifest digest that also changes on terrain edits. `metadata.version` selects the document format and stays at `1`.
2. Construct one input containing `map`, `branch`, the original `revision` and the edited `metadata`. Keep unchanged fields and stable IDs. Removing a collection member from this document deletes it.
3. For an inline release check, send that input to `map.metadata.validate`. It checks the current release profile, saved terrain, game rules, placement bindings and spawn clearance without advancing the branch. Success identifies the checked `revision` and `profile`. Candidate publication requires a separate run against the frozen manifest.
4. Save with `map.metadata.update` using [plan and apply](operations.md). Its dry run checks document structure, references, bounds and access. Builders can save incomplete work before every start position or required chunk exists. After apply, use the receipt's `revision` as the base for the next edit.
5. On `conflict`, fetch the head and compare the original, local and current documents by stable ID. Keep independent changes and ask the editor to resolve overlapping changes. Plan again against the refreshed revision. On `invalid_input`, use `details.path` to highlight the field or coordinate. Document pointers such as `/markers/flag/position/xyz` start at the metadata root. JSON Pointer escapes `~` as `~0` and `/` as `~1`.

In Studio, open the branch in **Maps**, stage changes in **Markers, spawns and regions**, then choose **Review changes** and **Save revision**. The editor sends the complete document and opens the saved revision at the same camera position. **Export JSON** copies the operation input into a read-only text box, including the original revision.

For a moved branch, the error includes `details.expected_revision` and `details.current_revision` when the caller can read the new head. Other conflicts, such as a changed access policy or an expired plan, can lack these fields. **Keep draft** leaves the edits on this page, including across preview refreshes. Export a copy before navigating away. **Discard draft and reload latest** fetches the branch again before opening it. Studio never silently applies the draft to a different revision.

## Version 1 coordinates and references

- Each dimension key is a Java resource location. Keep the world's dimension keys intact. Optional bounds use inclusive integer `min` and `max` triples in X, Y, Z order. Fractional positions belong to the block at the floor of each coordinate, including negative values.
- Preserve full position precision. Apply snapping only on an explicit editing gesture. Store spawn yaw and pitch separately in degrees. Positive pitch faces down. Pitch ranges from −90 to 90.
- Keys in `spawns`, `teams`, `regions`, `objectives`, `paths`, `markers` and `placements` identify objects within their collection. Editing a label preserves its key. Spawns and objectives use an optional `team` key. A marker's `public` flag determines player visibility.
- Cuboids use inclusive block bounds. Polygons list X, Z vertices in order with an implicit closing edge. Their `min_y` and `max_y` are inclusive. `ProtectedRegion::contains` includes edge blocks and requires the same dimension. A region's priority affects gameplay. Access checks cover every overlapping restriction.
- Paths are ordered arrays of at least two positions. A game field stores a type and value. For example, `{"type":"region","value":"goal"}` points to the region keyed by `goal`. Objective fields and region rules use the same type tags.

A spawn entry under a stable key in `metadata.spawns` can look like this.

```json
{
  "position": { "dimension": "minecraft:overworld", "xyz": [-0.5, 65.0, 3.5] },
  "yaw": 160.0,
  "pitch": -12.0,
  "purpose": "start",
  "team": "red"
}
```

This entry requires an existing `red` team. The [release validator](../../crates/atoll-world/src/validation.rs) counts distinct `start` and `player` blocks against team capacities or the unteamed roster maximum. It checks floor and clearance across the player's footprint, including adjacent chunks.

## Project, world and region access

The registry derives the project and subject from authentication. The project grants `maps.read`, `maps.write` and `maps.release` remain the upper limit. Use `map.access.get` and `map.access.set` with `maps.release` to manage restrictions. Always send back the current policy `version` and an explicit `policy`. Version zero means no policy has been written. A null policy restores project-only permissions.

Within a policy, `world` maps opaque subject IDs to arrays of actions. `regions` maps each restricted region ID to another subject-to-actions map. Unlisted subjects and actions are denied in each configured list. A region with no list inherits the world list. Actions are `read`, `edit`, `review`, `release` and `admin`. Keep at least one administrator on the world and every restricted region. A clone starts with a copy of the source policy.

Whole-document reads require access to every region. A point edit checks both the previous and proposed positions, including deletion and movement across dimensions. A furniture edit covers every block the piece occupies or reaches at either angle. If the pinned registry cannot establish that footprint, only a builder with edit access throughout the world can change the placement. Metadata changes affecting the entire game require edit access throughout the world. The [authorization code](../../crates/atoll-world/src/access.rs) conservatively checks bounding boxes for path segments and overlapping region edits. The inline release check requires both read and edit access. A policy change invalidates a staged write even if the branch head stays unchanged.
