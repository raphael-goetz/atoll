# Kraken in Studio

Kraken is the content system. Studio shows it as the place **Content**, at
`/operations/kraken`. The browser uses its existing staff session and the
[operation registry](kraken-operations.md). Links identify a network,
environment, screen and resource handles. Entry text, review comments and
sample bindings stay out of the URL. Opening a link to a draft under the wrong
environment fails before the editor loads.

Studio uses other words than the operations:

| In Studio | In Kraken |
| --- | --- |
| Item, text, menu … | An entry of a built-in type (schema) such as `atoll.item` |
| **Own types** | Schemas that a network registered itself |
| **Publish** | Drafts, checks, reviews and the publication |
| **Versions** | Releases, promotion, trials and restores |
| **Changes for**, **Published in** | The environment |

## Find and write content

The page combines the active release of the selected environment with its
unpublished changes. **Filter** narrows it by kind, status and author. Promoted
pins keep the author of the exact published edit when its draft is retained.

The network of `atoll up` has every built-in type. In another network a
reviewer chooses **Install built-in types** once.

**New** creates an entry with a lowercase namespaced key such as `hub:arrival`.
The server verifies ownership on each write. Opening a published entry starts
from the latest network authoring head, which can be newer than the deployed
pin. Saving a draft leaves all deployments unchanged.

After the first explicit save, valid edits to an unsubmitted entry save
themselves after 700 ms of inactivity. Reopening a submitted revision clears its
votes. Conflicts compare the original, current and proposed fields. Studio
combines independent object edits and lists with stable string IDs, then asks
for a choice on conflicting values, deletions or ambiguous ordering. A changed
authoring parent requires a fresh draft. **History** can stage an earlier
payload as a forward revision.

### Sidebars

Choose **New**, **More kinds**, **Sidebar**. The first line shows how many
players are online. Choose the title or any line in the picture to edit it.
Drag a line or use the arrow buttons to move it. **Only show** can limit
one line or the entire board to viewers who match an exact value. Blank
lines count toward the limit of 15.

The picture keeps every line available for editing. In **Language preview**,
try different **Example values** to see which lines the saved draft shows
a player. Add a language under **More options**. To change the refresh
interval, turn on **Show technical details** in the account menu and open
**Technical details** below the editor.

### Texts

Choose **Text** under **More kinds**. Type the line once and choose a value
such as **The player’s name**. A new value goes into every language. In a
different translation, move it to the right place in the sentence. **More
options** lets you add a value supplied by your game or remove a value from
all languages. The game must supply the same names and kinds of values.
If you delete a value while rewriting several lines, choose it again in
each language. Studio saves once every translation has all its values.

**Where this text is used** links to matching published content and pending
changes in this environment. Game rules and maintenance can refer to a text.
Scene captions are written in the scene itself.

### Player lists

Choose **Player list** under **More kinds**. Choose the top line, the names
or the bottom line in the picture. Changing the name format changes every
name. Under **Who comes first**, add the rank names your game uses and
move them into order. Unlisted ranks come last. The picture uses example
players with the ranks `member`, `guest` and `staff`. Try your own rank
and name under **Language preview**, **Example values**.

### Network settings

**Where players can go** lists the destinations that other editors create
when you pick a server. Changing one affects all its links after publication.
Check the warnings from the last saved change before you publish.

**Maintenance** shows who can join now. The schedule, roles and text are
content for games that read them. To restrict joining at the proxy, follow
**Settings → Joining**. Saving a schedule leaves that policy alone.

Open **More options** to schedule an event at a destination or set a switch
for everyone, a share of players or certain roles. Use the role names your
game recognises. Times use the browser's time zone. The end time is the
first instant outside the window. During a repeated hour in autumn the date
picker uses the earlier instant. Use technical details to enter an explicit
offset or to remove a destination.

### Heads-up displays

Start with a name to get a centred line above the hotbar. Choose a surface
and click a group in the picture or select it under **On the screen**.
Drag, press an arrow key or enter a distance in game pixels. Text, numbers
and bars move along one line. A background picture or a picture on its own
can move vertically too. In a mixed group, set **Down** on each picture.
Negative distances move left or up.

Use **Add to this group** to keep parts together when the text changes
length. A number or either amount of a bar can be a fixed integer or a
value supplied by the game. Choose both cell pictures for a bar. A notice
also needs a lifetime. Line width and languages are in **More options**.

When you change a font, choose a sign from the new font. Studio keeps the
change on this device until you choose the sign and saves both together.

The picture uses example values and a 320 × 180 game screen. The game
measures the runs, but the browser draws the letters and the position of
each surface is approximate. An incomplete group can be absent while you
choose its pictures. The preview draws at most 512 pieces. Publication
checks the complete display and its font references.

### Fonts

Choose a picture for the first sign. **Add a picture** finds an unused
name from the file name. Choose an existing sign to replace its picture
while keeping references to it. **More options** sets its height and how
far it extends above the line. A space can move the next sign left or right.

The sheet shows up to 24 signs at a time. Use their names in displays.
When the current release has a readable pack, the sheet also shows its
assigned character codes. The pack compiler assigns characters to new
names when it builds the pack. It keeps old reservations and measures
picture width from the PNG. The old width hint remains in technical details.

### Game rules

Open a game’s rules in **Games** to change and try them. A link from its
content entry checks that the game is still available. If only the content
remains, turn on **Show technical details** to inspect the full entry.

### Server listings and greetings

From either entry, follow **Settings → Joining** to change the name,
second line and picture shown in the server list. Joining starts from
the published version in Development. Opening it leaves your draft alone.
A listing takes precedence over a greeting. If you have only a greeting,
Joining creates a listing and keeps the original greeting.

For a specific draft, another environment or fields such as the displayed
player limit, use **Show technical details** in Content. The saved
language preview remains available on draft entries.

## Define an own type

1. Open **More actions**, **Own types**, then **New type**. Enter an ID such as
   `game.quest`. To make a new version of a type, open its latest version.
2. Add fields, choose their types and mark any required values. Select
   **Check compatibility**. Kraken checks every live authoring head in this
   family. **Type definition** shows the generated JSON.
3. Resolve any issues and check again. Each issue identifies the entry
   and field when available. **Go to field** jumps to the relevant control.
   Any change to the checked definition requires a fresh check.
4. With a staff session and both `content.read` and `cms.review`, choose
   **Register version** and its number. The server repeats validation during the
   write.

Registration is network-wide and immutable. Existing entries and deployed
releases retain their original versions. To correct a definition, register
another version. Built-in families use their own installers.

## Review and publish

1. Choose **Publish**. Compare with the parent or choose a different retained
   baseline under **Compare with**. With no parent, inspect the initial changes
   and saved previews.
2. Check the rendered languages and adjust sample bindings. Inspect the target
   profile, review policy, known consumers and recovery option. Consumer rows
   show observed assignments for the environment. They do not predict which
   fields a future grant will expose.
3. For delegated work, read the source, assumptions and questions. A staff
   session cannot edit as the agent. **Edit a personal copy** revises the
   proposal. Studio stages referenced additions first and remaps their
   typed references to the new identities. The original discussion and votes
   stay with the original proposal.
4. Run the checks, request a review, discuss or vote on the exact candidate. If
   the environment needs no second person, **Review and publish** does both.
   Inspect the network, destination, pins, affected entries and plan expiry
   before confirming.

## Versions

**More actions**, **Versions** lists the releases of the environment.

- **Send to…** promotes a retained release to another environment. The preview
  compares the source and destination runtime target, capabilities and review
  policy. Kraken has no per-field environment override layer. Promotion submits
  a locked destination draft with the same snapshot digest. Review it and
  publish separately under the destination policy.
- **Go back to this version** and **Bring back single things** prepare a complete
  or partial forward restore. See [history and recovery](kraken-history.md).
- **Try this version on a few servers first** schedules the guard of a trial.
  Do this before the publication.
- **Servers using this version** shows desired, downloaded, staged and active
  generations and any last rejection. A missing acknowledgement stays unknown.
- **Change review policy** sets how many approvals the environment needs. The
  environment list shows every environment of the network, including those from
  `environment.create`.

## Tests

The designer test in `crates/atoll-studio/src/kraken/tests/designer.rs`
enters a custom schema, registers it through the mounted form, publishes an
entry and promotes its release. It checks the refusal of an incompatible
edit and registers a compatible version without changing the existing pin.
The route test in `crates/atoll-studio/src/kraken/tests.rs` opens the real
authenticated Studio routes against an in-process HTTP host. It checks a
two-locale message, a blocked review, approval, release, rejection evidence,
promotion and identical content pins in staging.
