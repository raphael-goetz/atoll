# Check a part

From the repository root, run

```sh
atoll part check examples/parts/beacon-quests
```

The check reads a folder offline and lists what the current host can use.
It never runs a component, changes a network or grants a right. Use
`--json` for the two lists or for problems with relative files and one-based
lines. Use `--lock` to print the calculated lock alone. Review the output
outside the folder before saving it as `part.lock`. An existing lock must
match. When intentionally editing a part, move the old lock aside first and
compare both locks before replacing it.

## Author a folder

Start with [Beacon Quests](../../examples/parts/beacon-quests/README.md).
`part.toml` names a part, its exact semantic version and the compatible
versions of this contract. The initial host interface is 1.0.0. A part can
provide any subset of the following files.

| `kind` | `file` and extra fields |
| --- | --- |
| `type` | JSON with positive `version`, `json_schema`, optional `references` and `migrations` from earlier versions. A reference such as `/steps/*/map` crosses each array member. |
| `state` | The same schema shape, with `scope` of `player`, `entry` or `network` and positive `retention_days` on the declaration. `per_enrolment` narrows a player record to a pinned entry and enrolment. |
| `event` | A versioned schema for reviewed, public fields only and a subscription `right`. The host supplies the event ID, source and replay cursor. |
| `service` | A [service component](../atoll-game-sdk/wit/service/service.wit) and the permitted `definitions` and `state` families. The host supplies the authenticated delivery. |
| `game` | A [match component](../atoll-game-sdk/wit/game.wit), a typed `settings` family and the starting `recipe`. |
| `operation` | JSON with `version`, `summary`, `service`, `right`, `risk` and self-contained `input` and `output` schemas. The manifest ID is the operation name. |
| `page` | [Page JSON Schema](schema/page.json). Bind named reads and actions to controls. Arguments are field paths, constants are strings and labels are plain text. The default area is Content. |
| `recipe` | [Recipe JSON Schema](schema/recipe.json). Connect named ports of the same type. A recipe with `on` subscribes to an event. Omit it on an inner recipe. |
| `texts` | JSON map of message IDs to text for one locale. |
| `pack` | An asset with a namespaced `target` relative to the pack's assets directory. |
| `test` | A JSON fixture. The checker reads it. Its assertions belong to the part's tests. |

Each `[[provide]]` has a unique dotted `id`, a relative `file` and one
`kind`. Request exact rights at the top level. Dependencies supply no
authority. Use lowercase names starting with a letter, followed by letters,
digits, underscores or hyphens. Keep the IDs of steps, connections and
columns stable across edits. Bind an inner recipe by its step ID, for example

```toml
[[require]]
id = "trail.rules"
version = "^2"
optional = false
git = { url = "https://example.org/trail/rules", commit = "0123456789abcdef0123456789abcdef01234567" }

[[replace]]
recipe = "trail.advance"
step = "win"
with = "trail.tournament-win"
```

Leave out `git` to use local files. Each dependency pin records the exact
version, Git source if specified and BLAKE3 of its compact JSON lock, including
its own pins. Transfer each folder with its lock. Check the dependencies first
and pass the checked set and the operation registry lookup to `check_with`.
The resolver accepts an explicit set of versions. It rejects missing
required parts, cycles, duplicate owners,
incompatible versions, conflicting pins and ambiguous replacements. Missing
optional dependencies appear in `skipped`. The CLI checks a single folder
and does not fetch dependencies. A file digest detects changes against a
trusted lock. It does not authenticate the publisher.

## Connect a service and a page

The [advance recipe](../../examples/parts/beacon-quests/recipes/advance.json)
starts on a confirmed round result. `input.event` is the authenticated
delivery. The `win` step calls an inner recipe and connects its `eligible`
output to the same named input on `advance`. A replacement must have the
same signature. The condition returns only values. The action returns a
proposal, including a change against a supplied state handle and version.
The host must recheck the evidence, rights and versions before accepting it.

The SDK's `service::Guest` receives the function name and named arguments
as JSON alongside the original event, pinned definitions and permitted
snapshots. An operation uses its dotted name as the function and its input
as the arguments. A read returns only output. A service has no direct access
to storage or payments. A payment names a pinned reward and slot. The host
determines the enrolment, recipient, amount and receipt identity.

A page reads from named operations. A binding such as `selection.id` uses
the current selection and `context.environment` uses the host context.
Other bindings begin with a read name, or a form ID for an action. A form's
optional `source` selects its initial value, for example `draft.payload`.
The renderer passes edits through the registered operation. Labels are
plain text and the host keeps control of approval.

## Bounds

| Limit | Reason |
| --- | --- |
| 96 bytes per ID, 240 bytes and 12 levels per path | Portable names and bounded traversal. Absolute paths, aliases, links and case collisions are rejected. |
| 1,024 entries and 32 MiB per folder, including its lock | Limit directory work and bytes read in one check. The root Git metadata and the lock itself are excluded from the digest list. |
| 64 KiB of TOML and 1 MiB for the lock | Bound parsing and allow a path and digest per file. |
| 256 parts, 32 direct dependencies, 64 rights, 128 contributions and 64 replacements per part | Keep dependency resolution, permission review and the startup index bounded. |
| 8 MiB per component and 256 KiB per JSON description | Match the game compilation guard and ordinary management request size. |
| 32 KiB per page, 16 reads, 128 controls, eight levels and 32 columns per table | Keep on-demand loading, layout and keyboard traversal manageable. |
| 128 steps and 512 connections per recipe | Bound planning, graph traversal and review. Execution needs its own host budgets. |

The checker verifies component structure and the named export. The sandbox
must still check the full interface, imports and budgets. The registry must
check the caller, scope, arguments and current authority on each use.
Publication must resolve actual content IDs and versions against a release.
See [ADR-0015](../../docs/adr/0015-parts-and-recipes.md).
