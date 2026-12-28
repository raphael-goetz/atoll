# Atoll Studio UI v2

[Specimen](../../design/specimen.html) · [Component index](components.md) · [Screen layouts](screens.md) · [Design sources](design-sources.md) · [Tokens](../../design/tokens.json)

Studio gives game art room to stand out. A builder can scan a map for hours on a dark canvas. An operator can read a warning, identify the affected network and see what to do next without interpreting a color.

## Principles

- **Keep the target clear.** Use the network name in the desktop header unless the only network is still called “default”. Check the environment, affected resource and network again in “What will happen”. Name the action on the confirmation button, for example “Restart lobby”.
- **Establish hierarchy with type and space.** Give each page one question and one heading. Use at most one raised blue button. Write labels and actions in sentence case.
- **Preserve the reading position.** Align digits and reserve space for changing values. Keep the current row, log position and draft through refreshes. Show “No sample” for missing values and the last update for stale ones.
- **Use color with words.** Pair status with a symbol and a specific label. Distinguish a saved draft from a published change. Give failures a recovery action.
- **Keep the frame quiet.** Put lists and text directly on the canvas. Separate rows with hairlines. Reserve cards for things such as games, maps and items. Keep technical information in a named disclosure.

## Applying the tokens

Edit [tokens.json](../../design/tokens.json), run `cargo xtask tokens`, then run `cargo xtask tokens --check`. The generator validates paths, aliases, gradient stops, sRGB components and matching theme keys. The [generated stylesheet](../../design/tokens.css) contains the font faces. Each typography composite produces a `--type-*` shorthand and a `--tracking-*` property. Always apply both. The original `--font-ui` resolves to `--font-body`.

The root defaults to dark. Set `data-theme="light"` or `data-theme="dark"` on the document or a preview container. A System choice follows the operating system through `prefers-color-scheme`. Declare it with `data-theme="system"`. A fixed choice wins over the system palette. Persist the choice, never the resolved color values.

Load `atoll_ui::stylesheet()` once and give the document body class `ui`. A standalone Dioxus app can mount `UiRoot` instead. Keep component-specific properties under the component's own class. See [the foundation API](components/foundation.md) for sizing, theme events and font paths.

## Surfaces and ink

| Token | Dark | Light | Role |
|---|---|---|---|
| `--canvas` | `#000000` | `#FFFFFF` | Page and console background |
| `--canvas-band` | `#101010` | `#F5F5F5` | Alternating full-width band |
| `--surface` | `#1C1C1C` | `#FFFFFF` | Workspace panels and menus |
| `--card` | `#202020` | `#FAFAFA` | Flat content card |
| `--raised` | `#262626` | `#EDEDED` | Secondary controls and insets |
| `--selected` | `#182D45` | `#DCEBFF` | Selected row or route with a visible indicator |
| `--text` | `#FAFAFA` | `#0A0A0A` | Headings, copy and values |
| `--muted` | `#A1A1A1` | `#565656` | Descriptions, timestamps and hints |
| `--accent`, `--focus` | `#82BAFF` | `#054DA8` | Underlined links, active text and focus rings |
| `--border` | white 15% | black 15% | Decorative divider |
| `--card-edge` → `--card-edge-hover` | white 10% → 60% | black 10% → 60% | Card outline, including hover |
| `--edge` | `#818181` | `#757575` | Required field boundary |
| `--edge-strong` | `#D4D4D4` | `#404040` | Emphasized boundary |
| `--scrim` | black 80% | black 44% | Behind a modal surface |

All radii are zero except `--radius-pill` (999px), reserved for circular dots. Keep tags, status labels, tooltips, menus, images and avatars square. Use `--stroke-hairline` (1px) or `--stroke-strong` (2px). The legacy menu and dialog shadow properties resolve to `none`. Use a solid panel and a scrim to separate layers.

### Contrast on neutral surfaces

Ratios below are relative to 1, rounded to two decimals after the tests compare unrounded values. Each cell gives **dark / light**. The [contrast tests](../../xtask/src/tokens.rs) linearize the stored 8-bit sRGB channels, calculate relative luminance and divide the lighter luminance plus 0.05 by the darker plus 0.05. Studio requires 4.5 for all text and 3 for required graphics, including focus. Decorative dividers never identify a field on their own.

| Ink | Canvas | Band | Surface | Card | Raised | Selected |
|---|---|---|---|---|---|---|
| Text | 20.12 / 19.80 | 18.23 / 18.16 | 16.33 / 19.80 | 15.61 / 18.97 | 14.50 / 16.91 | 13.41 / 16.38 |
| Muted | 8.13 / 7.34 | 7.36 / 6.73 | 6.60 / 7.34 | 6.31 / 7.03 | 5.86 / 6.27 | 5.42 / 6.07 |
| Accent and focus | 10.42 / 7.97 | 9.44 / 7.31 | 8.45 / 7.97 | 8.08 / 7.64 | 7.51 / 6.81 | 6.94 / 6.60 |
| Success | 12.67 / 7.32 | 11.48 / 6.72 | 10.28 / 7.32 | 9.83 / 7.01 | 9.13 / 6.25 | 8.44 / 6.06 |
| Warning | 14.51 / 7.97 | 13.15 / 7.31 | 11.78 / 7.97 | 11.26 / 7.63 | 10.46 / 6.81 | 9.67 / 6.59 |
| Danger | 8.99 / 7.08 | 8.14 / 6.49 | 7.29 / 7.08 | 6.97 / 6.78 | 6.48 / 6.04 | 5.99 / 5.85 |
| Info | 11.89 / 7.57 | 10.77 / 6.94 | 9.65 / 7.57 | 9.22 / 7.25 | 8.57 / 6.46 | 7.93 / 6.26 |
| Edge | 5.39 / 4.61 | 4.88 / 4.23 | 4.37 / 4.61 | 4.18 / 4.41 | 3.88 / 3.94 | 3.59 / 3.81 |
| Strong edge | 14.17 / 10.37 | 12.84 / 9.51 | 11.50 / 10.37 | 10.99 / 9.93 | 10.21 / 8.86 | 9.44 / 8.58 |

### Actions and status

For a primary action use `--on-action` on all three fills. The resting outline `--action-edge` follows `--action`. Selection uses the same opaque ink and fill. A secondary control uses `--text` on `--raised`. Give destructive decisions a specific verb and a review step.

| Fill | Dark fill / ink | Light fill / ink | Contrast, dark / light |
|---|---|---|---|
| `--action` | `#E5E5E5` / `#171717` | `#171717` / `#FAFAFA` | 14.23 / 17.18 |
| `--action-hover` | `#FFFFFF` / `#171717` | `#303030` / `#FAFAFA` | 17.93 / 12.64 |
| `--action-pressed` | `#C4C4C4` / `#171717` | `#000000` / `#FAFAFA` | 10.28 / 20.12 |

For the game button, `--game-accent` is blue `#1766CF`. Near-white `#FAFAFA` text measures 5.24 against it. The outer `--game-frame` uses that blue at 40% and the inner `--game-face-edge` uses white at 40%. Use 2px edges and the `--shadow-pixel-text` shadow of 2px right, 2px down, zero blur and black at 50%. Move the face into the frame depth on press while keeping the hit area fixed.

Pair each status ink only with its own `-soft` fill or a neutral surface.

| Ink | Dark ink / soft | Light ink / soft | On soft, dark / light |
|---|---|---|---|
| `--success` | `#46E2A3` / `#073729` | `#006344` / `#D7F9EA` | 7.98 / 6.49 |
| `--warning` | `#FFD230` / `#3D2D07` | `#774500` / `#FFF1C2` | 9.20 / 7.06 |
| `--danger` | `#FF858C` / `#451A20` | `#AF152D` / `#FFE2E5` | 6.32 / 5.82 |
| `--info` | `#85CAFF` / `#102E46` | `#00588C` / `#DFF1FF` | 7.92 / 6.55 |

### Tags, charts and game content

A tag is a short category name. Use `--on-tag-<tone>` on `--tag-<tone>`. Saturated pairs stay constant between themes. Dark ink keeps red, blue and pink labels above the text threshold.

Use the same pairs for search highlights, log levels and warning banners. A transparent action on a banner inherits its ink while idle or busy. A selected primary toggle keeps the accent and selected fill together on hover. The [component checks](../../crates/atoll-ui/src/display/tests.rs) verify that each family uses the matching ink for its tag fills.

| Tone | Fill | Ink | Contrast |
|---|---|---|---|
| Neutral, dark | `#373737` | `#FAFAFA` | 11.41 |
| Neutral, light | `#E5E5E5` | `#171717` | 14.23 |
| Red | `#FF3346` | `#190206` | 5.52 |
| Blue | `#3385FF` | `#00122F` | 5.27 |
| Yellow | `#FFD230` | `#351D00` | 10.94 |
| Green | `#00D98B` | `#002716` | 8.68 |
| Pink | `#F52A89` | `#210013` | 5.19 |
| Amber | `#FFB900` | `#311600` | 9.79 |

Use `--series-1` through `--series-6` in stable order on `--surface`. Distinguish lines with markers and dashes. Include units, time zone and the same samples in a table. Leave gaps where data is missing.

| Series | Dark | Light | Surface contrast, dark / light |
|---|---|---|---|
| 1 | `#5094FF` | `#175BC4` | 5.70 / 6.31 |
| 2 | `#0CD796` | `#007954` | 9.07 / 5.44 |
| 3 | `#FFB900` | `#965700` | 9.89 / 5.74 |
| 4 | `#BD88FF` | `#8041BF` | 6.60 / 6.13 |
| 5 | `#FF627D` | `#C2274D` | 5.92 / 5.69 |
| 6 | `#28D7F2` | `#007688` | 9.81 / 5.32 |

The `--rarity-*` aliases for common, uncommon, rare, epic, legendary and mythic use text, success, info, accent, warning and danger respectively. Always show the tier name. Keep the sixteen `--chat-*` colors in labeled game swatches. Render transcripts in Studio ink and preserve the original message. Reserve `--art-*` for decorative artwork.

## Typography

The [local fonts](../../design/fonts/README.md) include Latin and Latin Extended subsets. Measurements assume a 16px root. Sizes use rem and unitless leading. Reserve pixel type for page and section headings, large figures, card names and the raised blue button. Set labels, table heads, chips, plain buttons and fields in Noto Sans. Preserve names and acronyms as written.

| Role | Face | Size / line in CSS px | Tracking |
|---|---|---|---|
| `--type-display` | Jersey 10 | 72 / 56 | −0.02rem |
| `--type-title` · h1 | Jersey 10 | 48 / 48 | −0.02rem |
| `--type-heading` · h2 | Jersey 10 | 28 / 28 | −0.02rem |
| `--type-metric` | Jersey 10 | 36 / 32 | 0 |
| `--type-subhead` · h3 | Jersey 10 | 24 / 24 | 0 |
| h4–h6 | Noto Sans semibold | 15 / 22 | 0 |
| `--type-lead` | Noto Sans | 20 / 32 | 0 |
| `--type-body`, fields | Noto Sans | 15 / 22 | 0 |
| Plain buttons | Noto Sans semibold | 14 / 20 | 0 |
| `--type-label`, `--type-eyebrow` | Noto Sans medium | 13 / 19 | 0 |
| `--type-caption` | Noto Sans | 13 / 19 | 0 |
| `--type-code` | Noto Sans Mono | 14 / 20 | 0 |

Below 768px use 36px page titles and 24px section titles. Let text grow and wrap. Keep running text within about 65 characters per line. Use muted ink for second lines, tabular figures for counters and tables, and monospaced text for paths, IDs and code.

## Layout and motion

Use a 4px grid. The number in `--space-6` means six steps, or 24px. Use 2px for optical alignment, 6px between a field and hint, 8px between controls, 12–16px within a group and 24px between related sections.

| Width | Navigation | Columns | Gap | Gutter |
|---|---|---|---|---|
| ≥1200px | 216px sidebar | 12 | 16px | 40px |
| 768–1199px | 64px rail | 8 | 16px | 24px |
| <768px | 288px drawer capped to viewport | 4 | 12px | 16px |

Use one 56px header row. Show a separate line only for a lost connection, a request limit or data more than 30 seconds old. Left-align the workspace and cap it at 1200px. Editors can use the full width. Keep long tables and code in labeled scrolling regions. Use 52px table rows, 13px headings and a footer only when there is another page. Stack layers in order from base (0), sticky (10), popover (20), scrim (30), dialog (40) to toast (50).

## Shared interaction states

Use the [shared button](components/controls.md) for actions and button-style links. Size an action to its label and keep that label on one line. Let groups wrap between actions, and give the password reveal action its full width. If a long label needs an ellipsis, keep its complete accessible name and show the full text in a tooltip.

Stack toasts upward from the bottom right, above the workspace. Keep them clear of the focused control. Route changes move reading focus to the main landmark, which carries the name of the page, without a caret or outline. Preserve the focus ring on every interactive control.

Use muted ink, canvas fill and a fine border for a disabled control. Preserve the label's opacity and explain why an action is unavailable. Use native `disabled` where possible. If a disabled action must remain discoverable by keyboard, set `aria-disabled` and block activation.

Keep the current target focused during a write. Mark the action `aria-busy` and `aria-disabled`, reserve its space and expose a progress name. For a read, mark only the updating region busy. Keep the last confirmed value while refreshing. Show elapsed time and expose the full local time on hover and to screen readers.

Reserve 4px inside scrollable content for the 2px focus ring and its 2px offset. For carousels, put this space inside each slide so its width still matches the scroll distance. Keep video focus on the surrounding surface so the ring stays visible over bright and dark frames.

Use `--motion-fast` (150ms) for hover and press, `--motion-base` (200ms) for small surfaces and `--motion-slow` (300ms) for a first reveal. Enter with `--ease-standard` and leave with `--ease-exit`. Limit a first reveal to a slight blur, fade and 4px shift. Offer pause for marquees. Never delay focus, telemetry or keyboard input. Reduced motion uses 0ms, disables transitions and animation, and shows the final state. Honor that preference in Rust render loops too.

## Imagery and identity

Pair the stepped island with the hand-drawn Atoll wordmark. Use the SVGs in [icons.rs](../../crates/atoll-ui/src/icons.rs) at heights of 16, 24, 32 or 48px. Give the pair a single accessible name. Keep a clear gap of at least 8px. Keep the orientation of the mark in right-to-left layouts.

Render sprites and skins with `ui-pixelated`. Use integral zoom steps and square crops for avatars. Reserve a media aspect ratio before loading. For a hero, place `--overlay-hero` (80% black fading to transparent) over the artwork and darken the underlying media enough for the brightest frame. A gradient alone cannot guarantee contrast. Use an opaque fallback. The footer uses `--glow-footer`, a low warm glow at the bottom edge. Decorative media should have an empty text alternative.

## Do and don't

| Do | Don't |
|---|---|
| Underline links and show a 2px focus ring with a 2px offset on the surrounding surface. | Remove an outline or clip it at a scrolling edge. |
| Keep interactive targets at least 32px square and 44px on coarse pointers. | Shrink the target to a 16px icon. |
| Brighten the card edge on hover. | Lift, scale, round or shadow the card. |
| Say “2 servers failed to start” and offer Retry. | Use a red dot as the whole message. |
| Test both palettes at 320px, 390px, desktop and 200% text size. | Assume a desktop screenshot proves keyboard access, forced colors or text reflow. |

Run `cargo test -p xtask` to check contrast and the generated files. Run `cargo test -p atoll-ui` for component states and [contrast on variable backgrounds](../../crates/atoll-ui/src/theme.rs). Those tests check every footer gradient stop, the header over the opposite extreme of brightness and the hero over a white frame. Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html` to inspect the component families. Check keyboard navigation, reduced motion and forced colors against [PL-028–034](../requirements/platform.md).
