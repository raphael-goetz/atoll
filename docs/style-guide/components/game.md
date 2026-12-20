# Game maker

Use these widgets to preview a local draft in Studio. The owner supplies authorized data, validates changes and decides when to save. Keep the network, environment and draft revision visible around the editor. Use stable, document-unique IDs without spaces for slots, inventories and hotbars. Remount an inventory with a new key when the draft identity changes.

## Items and inventories

`ItemStack::new(name, sprite)` creates one common item. The name is plain text. Supply a trusted square sprite URL. The optional durability value is the percentage remaining, capped at 100. The counter appears for counts other than one. Use `None` for an empty position.

`ItemSlot` takes an `id`, optional `item`, controlled `selected` state and `on_press`. Selection adds a corner mark and exposes a pressed state. Disabled slots cannot activate. An unavailable sprite falls back to the box glyph. Give the user a reason for a disabled slot or missing asset in the surrounding view.

A filled slot opens an `ItemTooltip` on focus or hover. The default `side` is above the slot. The panel flips and shifts at viewport edges. It stays open while the pointer crosses onto it. Escape dismisses it without moving focus. The same description remains available through `aria-describedby` when closed. The tier names come from `Rarity`. Lore and attributes accept chat formatting. Enchantment and durability have text equivalents. Use the standalone tooltip in normal flow for a persistent preview.

```rust
let mut draft = use_signal(|| {
    let mut slots = vec![None; 27];
    let mut item = ItemStack::new("Tidebreaker", "/sprites/tidebreaker.png");
    item.rarity = Rarity::Legendary;
    item.enchanted = true;
    item.durability = Some(78);
    item.lore = vec!["Forged below the <aqua>tideline</aqua>.".into()];
    item.attributes = vec!["§a+8 attack damage".into()];
    slots[0] = Some(item);
    slots
});
let mut selected = use_signal(|| 0_usize);
rsx! {
    InventoryGrid {
        id: "kit", label: "Diver’s kit", slots: draft(),
        on_change: move |next| draft.set(next)
    }
    Hotbar {
        id: "belt", slots: draft(), selected: selected(),
        on_select: move |index| selected.set(index)
    }
}
```

`InventoryGrid` uses row-major order with nine columns by default. A partial final row keeps its actual length and uses the same slot size as the full rows. Set `columns` for smaller menus. A zero value becomes one. With no slots the grid shows a first-use message.

`InventoryGrid` and `Hotbar` scale their square slots and sprites to the available width. Below the usual touch target they keep a 36px slot, close the gaps and share up to 2px of each neighboring border. Allow at least 316px for nine slots including the focus ring. At 320px use the full shell width, as in the [loadout example](../../../crates/atoll-ui/src/game/gallery.rs). A narrower embedded pane or an unusually wide custom inventory keeps local scrolling at the minimum size.

Each grid has one Tab stop. The [grid keyboard pattern](https://www.w3.org/WAI/ARIA/apg/patterns/grid/) puts focus on the button inside a cell. It stays at the row or column boundary instead of wrapping.

| Input | Result |
| --- | --- |
| Arrows | Move one slot |
| Home / End | First / last slot in the row |
| Ctrl + Home / End | First / last slot in the grid |
| Page Up / Page Down | First / last row containing this column |
| Enter, Space or click | Pick up, then move to an empty destination or swap with an occupied one |
| Drag a filled slot | Release over a destination in the same inventory to move or swap |
| Escape, Tab or drop on the source | Cancel the pickup without changing the draft |
| 1 through 9 in a focused hotbar | Select the corresponding slot |

Pickup leaves the original draft intact. Leaving the grid, dropping outside it, cancelling the pointer or refreshing the draft abandons the move. A completed transfer emits the full updated vector once. Announcements describe pickups, cancellations, moves and swaps. Both `InventoryGrid` and `Hotbar` support `disabled`. On touch screens, tap the source and destination to move a stack.

`Hotbar` uses the first nine entries and pads missing entries with empty slots. The selected index is zero-based and capped at eight. Arrows browse, then Enter, Space or click selects. Reflect the `on_select` index in `selected`. Advertise shortcuts near the inventory.

## Chat

`ChatText { text: message }` renders text and spans. Unknown codes, malformed colors and mismatched closing tags remain literal. Nest tags and close them in reverse order. A reset clears all open scopes. A legacy color starts a new color without decorations.

| Effect | Legacy | Tag |
| --- | --- | --- |
| Color | §0 through §f | `<gold>`, `<dark_aqua>`, `<#82EECE>` |
| Bold / italic | §l / §o | `<bold>` / `<italic>` |
| Underline / strike | §n / §m | `<underlined>` / `<strikethrough>` |
| Obfuscate | §k | `<obfuscated>` |
| Reset | §r | `<reset>` |

The sixteen chat token names accept hyphens or underscores. The default inline backdrop stays dark in either theme. Use `integrated: true` only with light text on a dark game surface at most as bright as the dark raised token. Dark inks mix toward white for contrast. Obfuscation preserves the original for assistive tools and becomes static under reduced motion. Never use obfuscation to hide sensitive data.

Use `chat_plain_text` for accessible labels. The [console and logs](panes.md) use the stricter `transcript` mode, with legacy colors and literal tags. Search and copy share the same visible text. Commands stay literal.

## HUD

Put one of each desired layer in a `HudPreview`. Supply a distinct `label` when comparing drafts. The harbor illustration is decorative. At narrow widths the sidebar moves below the title. All four layers accept formatted chat.

```rust
rsx! {
    HudPreview { label: "Harbor raid preview",
        Bossbar {
            title: "Reef guardian", progress: 68.0,
            color: BossbarColor::Purple, segments: BossbarSegments::Ten
        }
        Title { title: "Breakwater", subtitle: "Defend the <gold>harbor</gold>" }
        Scoreboard { title: "Tide watch", lines: vec!["Wave §e4 / 8".into()] }
        ActionBar { text: "§bBeacon lit" }
    }
}
```

`Bossbar` clamps progress to 0–100 percent. A missing or non-finite value shows progress without a numeric reading. Choose pink, blue, red, green, yellow, purple or white. Use a continuous bar or six, ten, twelve or twenty segments. `Scoreboard` keeps the first 15 lines, including blank spacers. The subtitle is optional.

## Portraits and cards

Use trusted, URL-encoded, same-origin images in Studio. The [Studio asset policy](../../../crates/atoll/src/studio.rs) restricts image sources. Keep access credentials and private identifiers out of media URLs.

- `PlayerHead` crops an 8 × 8 face at (8, 8) and the hat at (40, 8) from a 64 × 64 texture supplied as `src`. The default size is 48px, clamped to 16–128px. Multiples of eight keep pixel widths even. Missing or failed loads reveal a generated portrait based on `name`. Set `decorative` beside a visible name.
- `ServerCard` takes a name, square icon, version, MOTD and `ServerStatus`. Online entries show players, capacity and latency. Ping shows five bars below 50ms, four below 100ms, three below 200ms, two below 400ms and one otherwise. Offline and checking states omit counts and latency. Each reading includes a text equivalent.
- `PackCard` takes a name, square icon, formatted `formats` range, `size` including units, `layers` count and a `PackStatus` of Draft, Building, Ready or Failed. Server and pack cards accept an optional trusted `href`.
- `ModelCard` takes a name, a `media` element, optional label and tone pairs in `tags`, and ordered name and value pairs in `stats`. The caller owns the viewer’s accessible name, controls and fallback.

## Review

Run `cargo xtask ui-gallery` and open `target/ui-gallery/dark.html#game` or `target/ui-gallery/light.html#game`. The static examples use original artwork. In a mounted editor, test dragging, two-click moves, keyboard pickup and cancellation, edge placement, failed image requests, reduced motion and focus at 320px and 200% text size.
