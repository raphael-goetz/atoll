# Authoring rich text

Kraken uses one markup language for messages, sidebars, tab lists and server
list text. The Rust parser also targets Studio's WASM build. A
message with a text binding named `player` and an integer binding named `count`
can read

```text
<color:gold>Welcome, <bold><player></bold>!</color> Online: <count:int>
<hover:Open the chat box><click:support>Reply to support</click></hover>
```

The reply link suggests `/support ` with a trailing space. The viewer can add
text and choose whether to send it. Presentation code never executes a command.

## Tags

Close a paired tag with its name alone. Close inner tags first. A style applies
to all children, and the innermost matching style takes precedence.

| Paired example | Meaning |
| --- | --- |
| `<color:gold>Port</color>` | Named Java color |
| `<color:#12AaFF>Sea</color>` | Six hexadecimal RGB digits, case insensitive |
| `<gradient:#0088ff:aqua>Surf</gradient>` | Two endpoints, each a name or RGB |
| `<bold>Port</bold>` | Also `italic`, `underlined`, `strikethrough` and `obfuscated` |
| `<font:minecraft:uniform>123</font>` | Namespaced client resource, at most 128 bytes, following the [content key syntax](../../crates/atoll-content/src/identity.rs) |
| `<hover:Read more>Info</hover>` | Literal nonblank tooltip, up to 256 Unicode scalar values |
| `<click:help>Help</click>` | The registered actions are `help` and `support`. Both only suggest fixed chat input. |

The color names are `black`, `dark_blue`, `dark_green`, `dark_aqua`, `dark_red`,
`dark_purple`, `gold`, `gray`, `dark_gray`, `blue`, `green`, `aqua`, `red`,
`light_purple`, `yellow` and `white`.

A gradient spans the substituted text in order, even across nested decorations.
Each Unicode scalar, including whitespace, takes one step. Channels interpolate
linearly with nearest-integer rounding, ties up. A single character uses the
first color. Nested gradients, colors, client translations and keybinds are
invalid inside a gradient.

| Standalone example | Meaning |
| --- | --- |
| `<player>` or `<player:text>` | Literal string placeholder |
| `<count:int>` | Signed 64-bit decimal integer |
| `<ready:bool>` | `true` or `false` |
| `<translate:gui.done>` | Key translated by the client |
| `<keybind:key.jump>` | Key binding resolved by the client |

Placeholder names match `[a-z][a-z0-9_.]{0,63}`. Tag names are reserved.
Each use must agree with the declared type. Bindings are always data, so a
player name containing markup stays literal. Client keys use at most 128 ASCII
bytes, in nonempty dot-separated segments of letters, digits, underscores and
hyphens. Keybinds start with `key.`.

## Escaping and budgets

Use `\\`, `\<` and `\>` to write a backslash or angle bracket, including in
a tooltip. Every other escape is invalid. In a JSON string, double each
backslash again. For example, the JSON value `"\\<player\\>"` displays the
literal text `<player>`. To start a new line on multiline surfaces, use an
actual line feed (`\n` in JSON). Other control characters and the legacy
section sign are rejected in source and runtime text values.

The parser accepts at most 8,192 UTF-8 bytes, 512 syntax nodes and 16 nested
tags per field. Rendering accepts at most 4,096 Unicode scalar values after
substitution. Individual Kraken surfaces apply tighter line and width limits.
Errors point to a zero-based UTF-8 byte offset in the original markup. A bad
runtime value points to the placeholder that used it.

## Preview and protocol

Parse once with `Template::parse`, check the signature with `Template::validate`
and render each viewer's values with `Template::render`. The output contains
the component, plain text and the widest line's advance rounded up to pixels.
`Template::render_with_width` also returns that advance in half-pixels.
Both use the [measured default font](../../crates/atoll-content/data/README.md).
Translation and keybind identifiers stand in for client-local text. Custom
fonts, shaping, translations, key mappings and client settings can change the
final fit. For measured overlays, [HUD layout](fonts-and-hud.md) resolves
localized text on the server and draws named glyphs with release metrics.

Use the JSON component on component-capable surfaces. Only request
`Rendered::legacy()` for a string-only field such as the server version label.
It maps RGB to the closest standard color by squared RGB distance, applies
decoration and reset codes, drops hover, click and font data and substitutes
identifiers for unresolved client tokens.

The [pinned Java version](../../crates/atoll-content/src/lib.rs) uses
`click_event` and `hover_event`. The protocol shapes follow the pinned
[Java serializer](../../vendor/pumpkin/crates/pumpkin-util/src/text/mod.rs),
[style](../../vendor/pumpkin/crates/pumpkin-util/src/text/style.rs),
[click](../../vendor/pumpkin/crates/pumpkin-util/src/text/click.rs) and
[hover](../../vendor/pumpkin/crates/pumpkin-util/src/text/hover.rs) definitions.
[Golden fixtures](../../crates/atoll-content/tests/all/rich_text.rs) cover the
tree, component output, escaping, palette conversion and diagnostics.
