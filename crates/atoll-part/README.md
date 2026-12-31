# Check a part

From the repository root, run

```sh
atoll part check examples/parts/beacon-quests
atoll part catalogue
```

The check reads a folder offline and lists what the current host can use.
It never runs a component, changes a network or grants a right. Use
`--json` for the two lists or for problems with relative files and one-based
lines. To check a part with dependencies, run
`atoll part check wardrobe --with quests --with rewards`. Supply every
dependency folder, in any order. Nothing is fetched.

The [catalogue](catalogue.json) has one line per public name, sorted by
name. An omitted `kind` means `operation` and an omitted `version` means 1.
It includes rights, risks, the fields checked for calls and forms, and
the public guest contracts. For full validation rules and operation result
schemas, use the operation registry. The offline checker uses the installed
copy. Review changes and refresh it with `atoll part catalogue > crates/atoll-part/catalogue.json`.

## Author a folder

Start with [Beacon Quests](../../examples/parts/beacon-quests/README.md).
`part.toml` gives the part a permanent dotted ID, an exact semantic
`version` and the compatible `host` range. The initial contract is 1.0.0.
Use lowercase letters, digits and underscores, starting each segment with
a letter. Separate segments with dots. Local names such as steps have one
segment. File names may also contain hyphens.

Each `provide` item has its own dotted `id`, a relative `file` and one
`kind`. Reserve `atoll.*` for the public catalogue. Request exact `rights`
at the top level. Dependencies supply no authority.

An operation, event or fact can introduce a right, such as
`trail.progress.read`. That right belongs to your part. Owners and
administrators of the network hold it and can give it to others until the
part is removed or an update drops it. Choose a name outside `atoll` and the
first words that Atoll uses for its own rights, such as `players`. It must
not belong to another part or lie under that part's names.

A function can have a `right` too. It opens the function to other parts.
Without one, they can only use a function that decides or calculates. It
has no `reads` and no effect other than `atoll.notify`. A part needs every
right behind each step that it names in a recipe, a replacement or an
operation, on top of the author of that step. This holds through the inner
recipes of a dependency and for recipes that an operator saves. If a part
puts a step into such an inner recipe, everyone who uses the recipe needs
the rights of the new step too. Only the author of the recipe does not.

| Kind | File and extra fields |
| --- | --- |
| `type` | JSON with positive `version`, `json_schema`, optional `references`, `players`, [`rhythm`](#every-day-or-every-week) and `migrations` from earlier versions. A reference such as `/steps/*/map` crosses each array member. |
| `state` | The same schema shape, with an ordered `key` and positive `retention_days` on the declaration. Mark fields holding player IDs in `players` so the host can export and erase them. A record with the ID of a person in another field or in a text key is not saved. `migrations` are not available here yet. An update with another version or key is refused while a network still has records of the old one. |
| `fact` | JSON with `version`, `state`, a scalar `field`, a read `right` and optional `equals`. The host evaluates the projection privately. |
| `event` | A versioned schema for reviewed public fields and a subscription `right`. Explicitly list and close each object. Omit private references and player fields. |
| `service` | A [network component](../atoll-game-sdk/wit/service/service.wit), permitted `definitions` and declared `functions`. |
| `game` | A [match component](../atoll-game-sdk/wit/game.wit) with typed `settings`, `functions`, separate `start` and `end` functions and named `capabilities`. |
| `operation` | JSON with `version`, `summary`, the function it `uses`, `right`, `risk` and self-contained `input` and `output` schemas. It can be [`about`](#help-one-player) one player and one entry. A condition on the caller in `requires` is not available yet. |
| `page` | [Page JSON Schema](schema/page.json). Bind named reads and actions to controls. Content and the standard loading, empty, stale and error messages are defaults. |
| `list` | [List JSON Schema](schema/list.json) for rows that a player opens in the game, with an optional chat `command`. |
| `recipe` | [Recipe JSON Schema](schema/recipe.json). Connect named ports of the same type. A recipe with `on` subscribes to an event of a part or of Atoll (`atoll.*`), from the installation or the update that adds it. Events that go to webhooks, such as `case.opened`, cannot start a recipe yet. Omit `on` on an inner recipe. |
| `texts` | JSON map of message IDs to text for one locale. Name the file after the locale, such as `texts/en.json`. |
| `pack` | An asset with a namespaced `target` relative to the pack's assets directory. |

Keep examples and Rust tests beside the descriptions. They are locked like
other files. Run them with your own test suite. During development,
`check_draft` checks the descriptions before the binaries exist. A draft
cannot be used as a checked installation.

## Connect a service and a page

Declare a function once under its component with named `inputs` and
`outputs`, `reads`, authorized `facts`, `accounts` and permitted `effects`.
All six default to empty. The optional `right` is described above. A step
names the function as
`component_id.local_name`, another recipe, a fact or a catalogue action.
Give each step and connection a permanent ID. Supply inputs by wire or by
typed constants. Never make a player, delivery or proposal from a constant.
A recipe runs in the network by default. A game is a `match` recipe and
uses the match component's lifecycle and declared imports.

A record key is an ordered list of named `player`, `entry`, `text` or
`number` fields. An entry names its definition family. An empty list
selects a single network record. Here is a read of one player's progress
in the [quest manifest](../../examples/parts/beacon-quests/part.toml).

```toml
reads = { progress = { state="trail.progress", key={quest="event.entry", player="subject"} } }
```

Use a typed input, the authenticated `caller`, the affected `subject` or a
delivery field. The host resolves `event.entry` from the addressed entry or
the enrolment being processed. A round can be delivered once to each
matching enrolment. Its event names the `map`, the `outcome` for this player
and the `game`, if exactly one entry of Content describes that game there.
An optional `cutoff` names a bound entry key and a field of UTC
milliseconds. An event at or after that time is too late.

A record with a player and an entry in its key keeps the version of the entry
that it was first saved with. Clicks, lists and operations work with this
version until the record is deleted or its [day or week](#every-day-or-every-week)
is over, so the terms of a player never change halfway.

A record with an entry and no player, such as the stock of a shop, belongs to
everybody and keeps no version. Whoever uses it brings the version, which is
the one of their own records about this entry or else the current one. So a
new price counts at once although the stock is older, and players with an old
and a new version use the same stock. Put into such a record only what may go
on under new terms, for example a number. Never copy terms into it, such as
the price.

An alarm keeps the version from when it was set. A shop that restocks by alarm
has to set it again when it hears `atoll.entry.released`.

For an overview, bind only the beginning of a key and supply `limit`. An
empty key lists every record of the state, and a key that begins with a
player lists what this player has about all entries. The function must back
a read operation. The host selects one page and supplies `next_cursor`. Use
the optional string `cursor` on the next request. An account names a player
or one exact record. A fact uses a complete key. For example,
[finished](../../examples/parts/beacon-quests/types/finished.json) returns a
boolean without disclosing progress. To act on the caller's own record, bind
its player key to the authenticated caller.

A fact can also look beyond the addressed entry, in two ways:

```toml
facts = {
    before={fact="trail.finished", key={quest="event.entry/after", player="subject"}},
    running={fact="trail.running", key={player="subject"}}
}
```

- `event.entry/after` follows the reference `/after` of the addressed entry
  to another one, for example a quest that has to be finished first. In the
  function of a list this is `list.entry/after`. An entry without that
  reference makes the fact `null`.
- Without the entry, a fact with `equals` is a number: for how many entries
  of this player it holds. That way a part can limit how much somebody has
  under way. What belongs to an earlier day or week no longer counts.

The SDK's `service::Guest` receives the local function name, named JSON
arguments, authenticated event, pinned definitions and permitted records.
The definitions are the addressed entry and what it refers to, as far as
their types are in the `definitions` of the service. An entry of another
type is left out, with everything that only it leads to. So name the types
that the service reads, and the ID of anything else is in the entry.
The [advance recipe](../../examples/parts/beacon-quests/recipes/advance.json)
connects the `eligible` decision to the action. The host must freeze every
step's reads, check versions and record delivery receipts together with the
changes. A payment names a supplied enrolment, its pinned reward and slot.
Only the host can determine the recipient and amount. The WIT contract
defines the consent, limits and receipts for transfers and reversals.

Page arguments use paths such as `selection.id` and `context.environment`.
Use a read name or form ID for another binding. Constants are strings.
An entry form can load a `source` such as `draft.payload`. An
`operation_form` edits fields from the operation's input schema. Bind the
values to a separate action. The host always controls confirmation. Before
a person agrees, Studio lists in the host's own sentences which part pays or
moves how much to whom, and what else the operation changes.

A field with a `picker` offers the published entries of that type. In an
`operation_form` the picker `atoll.player` finds a player by name. Give the
input the same type with `x-atoll-type` in the operation's schema. Entries
need the right `content.read` and players the right `players.read`.

A `table` shows the rows of a read. If the operation's output marks a field
of these rows with `x-atoll-type`, its column shows the name of the entry and
leads to its editor. With `"entries": "trail.quest"` the table lists every
entry of that type with its state and a button for a new one, also an entry
that the read does not know yet. Let the first column hold the entry then.

A page about one player binds `selection.player`. Studio shows a field for
the name above such a page and loads the page as soon as somebody is chosen.
Both need the same rights as a `picker`.

Studio builds the form of an entry from the `json_schema` of its type. Give
a field a `title` in everyday words, and a `description` where a sentence
helps. In a choice (`oneOf`) the `title` of `kind` is the question and the
`title` of each shape one of the answers, so the form shows only the fields
that belong to the answer. `x-atoll-names` has a word for each value of an
`enum`, and `x-atoll-order` lists the fields in the order of the form. The
start values are the `default` of each field. If players read some fields in
a list, name them in `x-atoll-row`, the name of the row first. The form then
shows them beside the fields as they look in the game.
[A quest](../../parts/quests/types/quest.json) uses all of them.

Studio names your part above its pages and in every window that a page
opens. The form of an entry names the part that its fields come from. Do not
ask for a password, a passphrase, a recovery code or a sign-in code in a
title, a label, the description of a field or the summary of an operation.
The checker refuses such words, also in the messages and the command of a
list for players.

## Talk with players

A click carries a word and one entry. Declare each word that your part
answers, with a label for the person who builds a menu, a character or a
sign. The label appears there under **When a player clicks it**, followed
by the entries of that type.

```toml
words = [{ name="accept", label="Accept a quest", entry="trail.quest" }]
```

A recipe names the word that starts it in `on`, such as
`{"event":"atoll.interaction.accepted","version":1,"word":"accept"}`. Every
word needs such a recipe in the part that declares it. Two parts cannot
declare the same word for the same type, but they can use it for types of
their own. A click only starts recipes of the part that declares the word
for the type of the clicked entry, and of parts that directly depend on it.
If your part knows the word for several types, give a recipe an input of the
type that it is for.

An entry can also wait for a click on a character or a floating text of the
network without any word. The type names it in its `references`, such as
`"/steps/*/who": "atoll.npc"`, and a recipe waits for `atoll.figure.clicked`.
The recipe runs once for each entry that the player has taken up and that
names the clicked `figure` in the event's body. Nobody has to set anything on
the figure. Its own action or conversation goes on as usual, and a floating
text that an entry names can be clicked even if it has no action.

A `list` shows a player one row for each entry of a type. It has a format
of its own instead of using a page, because a page is made of operations,
rights and forms, and a player has none of them. A list only needs a title,
rows and words, so both stay easy to read.

```toml
{ kind="list", id="trail.quest_list", file="lists/quests.json", command="quests" }
```

[The quest list](../../examples/parts/beacon-quests/lists/quests.json) names
the type of its entries, one function of this part and messages from its
`texts`. The host calls the function once for each entry in the current
content of the player's server, and for each entry that the player has
already started. The function has no inputs and can only read. Bind the
entry of a record key to `list.entry` and its player to `caller`.

```toml
overview = {
    outputs={look="atoll.text", name="atoll.text", done="atoll.number", of="atoll.number"},
    reads={progress={state="trail.progress", key={quest="list.entry", player="caller"}}}
}
```

Each call returns one row. `name` is its first line, and `look` picks one of
the `looks` in the file. An empty `look` leaves the entry out. A look has a
picture, messages below the name and the word that a click sends together
with the entry. Write `{done}` in a message for the output of that name. An
output `picture` of the type `atoll.item` can replace the picture with an
item of Minecraft or with an own item, by its ID. Rows follow the order of
the looks and then of the names. Texts are shown as they are, without
colours or other codes, in the player's language if your part has a file for
it and in `en.json` otherwise.

The same holds for a message that a function sends with `atoll.notify`.
`{title}` in it stands for the text or number of that name in the function's
answer. An answer without it is refused, so test every message.

An item that Minecraft does not have becomes paper, and an entry whose row
cannot be read is left out without the others. The page of your part in
Studio says so, and the log of Atoll names the entry and the reason.

A menu in Content can show a list instead of its own pages, so buttons,
characters, floating texts and items open it like any other menu. The
optional `command` opens it from the chat. A command that Atoll, Minecraft
or another part already uses is refused at installation. The owner of the
network can switch it off.

## Every day or every week

A reward is paid once for each player, entry and slot, for good. An entry
that a player can do again needs a rhythm. The type names a text field that
offers `once`, `day` and `week`, or some of them, so whoever writes an entry
chooses for each one.

```json
"rhythm": {"field": "/often", "keep_while": "garden.gift_waits"}
```

The host reads the field from the version of the entry that the player takes
up. It derives the day or the week from its own clock and the time zone of
the network, saves it with the first record about this player and this entry
and pays each slot once per day or week. A function sees neither of them and
cannot change them. Weeks begin on Monday.

Everything that the player has about the entry is over at the end. Its
records read as absent, a round no longer counts for it, and the list shows
the entry like a new one. The next change starts it again with the current
version. `keep_while` names a [fact](#author-a-folder) of this part about
one player and one entry of the type. While it is true, for example because
a reward is still to be collected, the entry stays and pays the reward of
its own day.

`message` names a [text](#author-a-folder) of this part, such as "New gifts
are waiting for you." Everybody who is online reads it when a new day or week
begins and a published entry starts over with it. The part needs the right
`messages.send` for that.

An operation that lets a player start over never opens a second payment
within one day or week. What was paid stays paid. The player goes through
the entry again, and the paid slot is left out without an error.

A record about the entry alone, such as a stock or a count, starts anew with
each day or week too. A record that names more than one player has no rhythm.

The owner of the network chooses the time zone in Settings. To see the next
day without waiting for it, start a local network with
`atoll up --offline-dev --days-ahead 1`.

## Help one player

Staff sometimes have to put right what one player has saved. An operation
that opens a record, sends a message or pays a reward says whom and what it
is `about`, with the names of two of its inputs.

```json
"about": {"player": "player", "entry": "quest"}
```

The input for the player has the type `atoll.player` and the one for the
entry a content type. Bind the key of a record to these inputs. For the
player you can also write `subject`. Leave out the one that you do not need.
An overview with `limit` needs neither. A record of a second player is
refused, because the review and the audit log name only the first one. The
record of the `caller` is allowed.

The host looks for both before it calls the function, and again when it
saves the change. Every player that an operation names has to belong to the
network. The entry has to be in the current content, unless the player has
started it. A started entry comes in the version from that time. The function
receives the same definitions as after a click, and the player reads its
messages while they are online. The audit log keeps who did this for whom.

[An operation of the example](../../examples/parts/beacon-quests/types/reset.json)
lets one player start a quest over. The
[page for it](../../examples/parts/beacon-quests/studio/players-page.json)
asks for the player with `"picker": "atoll.player"` and for the quest with
its type.

## Replace and share

```toml
[[require]]
id = "trail.rules"
version = "^2"
git = { url = "https://example.org/trail/rules", commit = "0123456789abcdef0123456789abcdef01234567" }

[[replace]]
recipe = "trail.advance"
step = "win"
with = "trail.tournament_win"
```

Leave out `git` to use local files. A replacement must match the step's
scope and named inputs and outputs. A different part can declare
`stands-in = { id = "trail.rules", version = "2.1.0" }` at the top level.
It keeps its own ID and release. It must supply every used name with a
compatible contract. Only one provider and one replacement per step are
allowed in the proposed installation.

Use `--lock` to print the calculated lock alone. Review it outside the
folder before saving it as `part.lock`. An existing lock must match. Move
it aside before an intentional change and compare both locks. Keep text
line endings stable. Every byte matters. Each dependency pin includes its
actual provider, version, Git source if specified and BLAKE3 of its compact
JSON lock, including its own pins. Transfer each folder with its lock.
Digests detect changes against a trusted lock. They cannot authenticate
the publisher.

## Bounds

| Limit | Reason |
| --- | --- |
| 96 bytes per ID, 240 bytes and 12 levels per path | Portable names and bounded traversal. Absolute paths, aliases, links and case collisions are rejected. |
| 1,024 entries and 32 MiB per folder, including its lock | Limit directory work and bytes read in one check. The root Git metadata and the lock itself are excluded from the digest list. |
| 64 KiB of TOML and 1 MiB for the lock | Bound parsing and allow a path and digest per file. |
| 256 parts, 32 direct dependencies, 64 rights, 64 words, 128 contributions and 64 replacements per part | Keep dependency resolution, permission review and the startup index bounded. |
| 8 MiB per component and 256 KiB per JSON description | Match the game compilation guard and ordinary management request size. |
| 10 seconds to compile a component | Find out at the installation, not at the first click, that a component takes too long. |
| 32 KiB per page, 16 reads, 128 controls, eight levels and 32 columns per table | Keep on-demand loading, layout and keyboard traversal manageable. |
| 32 KiB per list description, 16 looks, eight lines per look, 48 characters per title, 80 per line and 120 per other message | Fit the window of a player in both editions. |
| 256 entries and 256 rows per opened list, first those that the player has taken up | Each entry costs one call of the function. A window shows 45 rows and turns pages without asking again. |
| 80 characters per title or label, 200 per page message or operation summary | Keep navigation, tables and buttons readable, also on a small screen. |
| Eight key fields, 96 bytes per text key, one page of at most 256 records | Bound index width and the host's read set. |
| 128 functions per component, 128 inputs and 128 outputs per signature | Keep function lookup and argument review manageable. |
| 128 steps, 512 connections and 1,024 total ports or constants per recipe | Bound planning, graph traversal and review. Execution needs its own host budgets. |
| 10 million records or 4 GiB of saved data per part and network | Stop a part that saves without end. A hundred records for each of 100,000 players fit. Changing and deleting records stays possible. |
| 64 alarms per part, each 30 seconds after it was set at the earliest | Stop a part that sets its next alarm from the last one without a pause. |
| 32 local schema jumps per lookup | Stop cycles and repeated expansion of shared fields. |
| 256 problems, 1 KiB per field and 64 KiB of diagnostic text | Preserve space for a notice when a folder has too many errors to show at once. |

The checker verifies component structure and named exports. The sandbox
must still check the full interface, imports and budgets. The registry must
check the caller, scope, arguments and authority on each use. Publication
must resolve actual content IDs, migration code and stored versions against
a release. See [ADR-0015](../../docs/adr/0015-parts-and-recipes.md).
