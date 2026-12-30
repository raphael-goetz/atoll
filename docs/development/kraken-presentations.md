# Kraken presentations

These five version 1 schemas use the existing revision, draft, review, release
and distribution paths. Install them once for each network. The public Rust
types and generated editor schemas live in
[the built-in module](../../crates/atoll-kraken/src/builtin/mod.rs).
Use the [rich-text guide](rich-text.md) for tag syntax and escaping.

| Schema ID | Rust input | Compiled consumer type |
| --- | --- | --- |
| `atoll.message` | `Message` | `CompiledMessage` |
| `atoll.sidebar` | `Sidebar` | `CompiledSidebar` |
| `atoll.tab_list` | `TabList` | `CompiledTabList` |
| `atoll.motd` | `Motd` | `CompiledMotd` |
| `atoll.server_list` | `ServerList` | `CompiledServerList` |

## Author and preview

`Kraken::register_builtins(&catalog)` installs these five definitions together
with the [network, gameplay and pack schemas](kraken-gameplay.md) atomically.
Repeating the call with identical definitions is safe. A conflicting definition
leaves every schema unchanged. `BindingCatalog::schemas()` exposes the full
set of self-contained editor schemas. Use `presentation_schemas()` for just
these five. The `x-atoll-bindings` annotation
pins the allowed signatures per schema, even across control-process restarts.
Registration is an administrative operation. A new catalog for an already
registered network needs a new schema version and migration.

For a localized message, save a payload like this one under a key such as
`hub:greeting` with the schema ID `atoll.message` and version 1.

```json
{
  "locales": {
    "network_default": "en",
    "required": ["en", "de"],
    "fallbacks": {"de-CH": "de-AT"}
  },
  "placeholders": {"player": "text", "count": "int"},
  "text": {
    "translations": {
      "en": "Welcome <player>! Online: <count:int>",
      "de": "Hallo <player>! Online: <count:int>"
    },
    "packaged": "Welcome <player>! Online: <count:int>"
  }
}
```

Every localized field has a `translations` object and a final `packaged` string.
Store the packaged value with the revision so an offline client and an older
match use the same fallback. A message declares up to 64 placeholder names.
Every translation and the packaged text must use all and only those names with
the declared types. Repetition and reordering are allowed. A runtime value
cannot inject tags. Supplying extra values is safe, missing or mistyped uses
produce an error.

Language settings travel with each revision. Copy the network policy into
`locales` when authoring. Each of up to 64 distinct required locales must be
present in every localized field, including maintenance variants. Each field
supports up to 64 translations. Use two to four lowercase ASCII letters for
a language and an optional hyphenated qualifier. Use two or three uppercase
letters, three digits or a four-letter title-case script. This covers
[Java locale variants](../../vendor/pumpkin/crates/pumpkin-util/src/translation.rs)
such as `enws`, `sah-SAH` and `zlm-Arab`. A viewer can supply `de_at` or `de-AT`.

1. Try the exact viewer locale and then its language.
2. Follow optional fallback links from the exact locale and then its language.
   Each target tries its exact and language entries before following more links.
   Validation rejects cycles, including edges from a region to its language,
   even when translations would mask them. There can be at most 64 links.
3. Try the exact network default and finally the packaged string. An unsupported
   viewer locale starts here.

For repeated previews, `catalog.compile(MESSAGE, &payload)?` returns a parsed
presentation. Call `render(locale, &values)` as sample data changes. For a
single preview of the JSON above, use the pure helper below.

```rust
use atoll_kraken::builtin::{BindingCatalog, MESSAGE, Value, Values, preview};

let catalog = BindingCatalog::default();
let values = Values::from([
    ("player".into(), Value::Text("Sailor".into())),
    ("count".into(), Value::Int(12)),
]);
let result = preview(MESSAGE, &payload, &catalog, "de_at", &values)?;
```

A `Preview` contains the resolved components, plain text, widest line in
estimated pixels and surface-specific metadata. Errors identify the field by
JSON Pointer and markup errors add the UTF-8 byte offset within that field.
The same semantic checks run before saving a revision and during consumer
staging. All locales, hidden rows and inactive variants are checked. Actual
substitutions are measured again at render time.

## Bindings and layouts

Inline placeholders read registered bindings. For example, `<online:int>`
uses an integer and `<player>` uses text. The caller supplies sample or live
values, including the already formatted clock. A field may use a subset of
the catalog. Register additional names with `BindingCatalog::register` before
installing schemas and configure each consumer with the providers it supports.

| Audience | Text | Integer | Boolean |
| --- | --- | --- | --- |
| Public status and viewers | `server`, `group`, `time` | `online`, `server_online`, `group_online` | `maintenance` |
| Viewers only | `player`, `rank` | `queue_position` | `spectator` |

All four layouts carry `locales` and `refresh_ticks`. Viewer layouts permit
5–1,200 ticks and public status layouts permit 20–1,200 ticks.

- **Sidebar** uses a localized `title` and 1–15 ordered `lines`. Each row has
  localized `text`. The whole sidebar and individual rows accept an optional
  `visible_if`, such as `{"binding":"spectator","equals":false}`. Comparisons
  require the exact type and accept at most 64 bytes of printable text. A
  hidden row needs no values for its text. Conditions only affect presentation.
- **Tab list** has localized `header`, `footer` and `name_format` fields.
  `sorting_groups` lists up to 64 distinct lowercase rank keys, each 1–32 bytes.
  With groups configured, supply the displayed player's `rank`. The result
  includes its zero-based sort index. Unlisted ranks sort last.
- **MOTD** has exactly two localized `lines` and an optional `maintenance`
  pair. `MotdPreview::description()` joins them as independently styled
  components with a line feed.
- **Server list** has a `normal` listing and an optional `maintenance` listing.
  Each contains two localized `lines`, a localized `version`, an optional
  `icon` and optional `players`. An icon is an [asset reference](../../crates/atoll-content/src/identity.rs)
  with a namespaced PNG path (at most 256 bytes) and a lowercase BLAKE3 hash.
  The asset pipeline must verify the image bytes and dimensions. For counts,
  use e.g. `{"online_binding":"online","display_max":100}`. The binding must
  be a public integer in 0–2,147,483,647, and the advertised maximum must be
  positive in that range. The displayed count can exceed the advertised
  maximum. Neither affects participant, spectator or connection admission.
  Omitting `players` requests a hidden count. In Rust, check
  `atoll_wire::Status::players_hidden` before using the counts. Both
  numbers are zero when hidden. Only `version.name` gets legacy section
  formatting. The host sets the protocol number.

For both status layouts, a true `maintenance` value selects the replacement
when present. Otherwise the normal presentation applies. Scheduling or
enabling network maintenance belongs to the host. A binding used in markup
always needs a value.

## Layout budgets

These are Atoll authoring limits for the [pinned Java profile](../../crates/atoll-content/src/lib.rs).
Lengths count visible UTF-16 code units per line, excluding formatting codes.
Widths use the [default-font estimate](rich-text.md#preview-and-protocol).
Client settings, translated keys and custom font advances can change actual fit.

| Field | Lines | Units per line | Pixels per line |
| --- | ---: | ---: | ---: |
| Message | 16 | 1,024 | 4,096 |
| Sidebar title | 1 | 64 | 192 |
| Sidebar row | 1 | 64 | 240 |
| Tab header or footer | 8 | 256 | 480 |
| Tab name | 1 | 48 | 180 |
| MOTD or listing line | 1 | 64 | 270 |
| Version name | 1 | 32 | 160 |

Each component can occupy up to 65,536 compact JSON bytes, reduced to 8,192
per MOTD line. The final status adapter must also bound the complete
[status JSON](../../vendor/pumpkin/crates/pumpkin-protocol/src/java/client/status/status_response.rs),
including the icon, to the [writer's byte limit](../../vendor/pumpkin/crates/pumpkin-protocol/src/ser/mod.rs).

## Read a published snapshot

Enable the Kraken `client` feature and call
`Compiler::register_builtins(&catalog)` before opening the client. Give the
consumer only the schemas and fields it needs through its distribution grant.
The SDK stages typed templates on a worker and switches them at the live
boundary. An incompatible binding rejects staging and keeps the previous view.

Use `view.message(id, locale, &values)?` or `view.sidebar(id, locale, &values)?`
on the immutable view. A hidden sidebar returns `None`. Other types use
`view.get::<CompiledMotd>(id)` (or the corresponding compiled type) followed
by `render(locale, &values)`. No read consults storage, parses markup or fetches
player state. For a moderation decision, retain the rendered explanation and
`view.revision(id)` at decision time. Subsequent template edits create new
revisions. Sanction storage and support message delivery are separate steps.

The [authoring fixtures](../../crates/atoll-kraken/tests/all/builtin.rs) show
complete JSON for all five types. The [SDK test](../../crates/atoll-kraken/tests/all/builtin_sdk.rs)
demonstrates publication, pinned and updated views, rejection and offline reads.
