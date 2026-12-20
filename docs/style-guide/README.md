# Atoll Studio design guide

[Open the specimen](../../design/specimen.html) · [Component specifications](components.md) · [Screen layouts](screens.md) · [Source audit](o7-reference.md) · [Tokens](../../design/tokens.json) · [CSS](../../design/tokens.css)

Atoll Studio is the workspace for building and running a Minecraft network. Give an operator a clear reading of server health in a few seconds. Give a builder room to work on a map for hours. Both should know which network they are changing before they act.

These are design decisions for Atoll. The source observations behind them, including the distinction between the public site, dashboard and editor references, live in [the reference notes](o7-reference.md). All Atoll examples use fictional data.

## Principles

1. **Keep the target visible.** Show network and environment in the shell. Repeat the affected group, version or player where a change is confirmed. Prefer “Restart Lobby” to “Continue”.
2. **Make the next action obvious.** Give one action in the active task a warm yellow fill. Use violet to show where the user is. Keep destructive decisions visibly separate from routine work.
3. **Preserve the operator’s place.** Align digits, reserve space for changing values and retain selection through refreshes. When telemetry stops, show the last update and explain the gap. A missing value is never zero.
4. **Give the game the color.** Keep chrome quiet around item art, map tiles and animation rigs. Use a stepped silhouette for identity and crisp line icons for controls. Keep every piece of interactive text on an opaque, known background.
5. **Make every edit reviewable.** Separate saved drafts from published changes. Show a diff, scope and recovery path before a consequential operation. Apply the same review to an AI suggestion as a hand edit.

## Identity and language

Use **Atoll** for the project and **Atoll Studio** on first mention of the app. **Studio** works inside the app. Use sentence case for pages and actions, preserve user-chosen capitalization, and distinguish a server *group* from a running *instance*. Use **Copilot** for the assistant and **CMS** for versioned entries. Technical names stay selectable and retain their original case.

The mark is a stepped island ring with an open channel and a small sun, drawn on a 32-unit square. Use the original `#atoll` symbol in [the specimen](../../design/specimen.html) as the master. At 24px or larger, place it 8px before the live word **Atoll** in Space Grotesk 700, 20/28px, tracking −0.4px. Keep half the symbol width clear on all sides of the lockup. Use a 32px mark in the shell and the symbol alone on the rail. At 16px, use the silhouette alone. Set the mark in `--action` on dark or `--accent` on light and the word in `--text`. Use a single ink for print. Keep the proportions, counters and horizontal baseline intact. Do not copy reference marks, pixel fonts or launch animations.

Use calm, specific language. Put the consequence first in an incident. Give the user a next step and state what survived. Omit blame, jokes during outages, opaque error codes as titles and promises about work that has only been queued.

| Situation | Studio copy |
|---|---|
| Saved locally | Draft saved. Players still see version 8. |
| Partial failure | 2 of 12 servers could not update. Retry the failed servers. |
| Confirmation | Restart Lobby? 184 players will return to the queue. |
| Data unavailable | Metrics paused. Last update 4 minutes ago. |
| Proposal | Review 3 changes to Survival before applying them. |

Use locale-aware numbers and dates. Show units in headers or beside values. Use an explicit time zone for charts and incident records. Pair “TPS” with “Ticks per second” on first use or in the metric description. Mask private data in screenshots, previews, logs and copy actions.

## Token contract

[`design/tokens.json`](../../design/tokens.json) is authoritative. It uses the [Design Tokens Community Group format](https://www.designtokens.org/tr/2025.10/format/) and [sRGB color objects](https://www.designtokens.org/tr/2025.10/color/). [`design/tokens.css`](../../design/tokens.css) is the browser projection. Change JSON first, then update the projection, pair tables and specimen in the same change.

- Default to **System**. With no root `data-theme`, follow `prefers-color-scheme` before first paint and as it changes. Set `data-theme="light"` or `data-theme="dark"` on the root before first paint for a fixed choice. Save only an explicit user choice. Both groups have the same keys. Scoped previews can set either value on their own root.
- Drop `theme.<mode>.` from each mode path. Join remaining segments with hyphens and prefix `--`. Thus `theme.dark.rarity.epic` becomes `--rarity-epic` and `space.4` becomes `--space-4`. Keep same-mode aliases as `var()`. Resolve cross-mode aliases to the referenced literal at build time. Emit sRGB as 8-bit hex, including alpha via `rgb()` where needed. Keep dimensions and durations in their declared units.
- Emit each typography composite as a `font` shorthand and a separate tracking property. Apply both together. Use a unitless line height. CSS breakpoints are literal copies of `breakpoint.*`. CSS media and container conditions must be updated with them.
- Load the CSS once at the Dioxus root. Render controls with typed size, intent and state props. Derive visual state from native attributes, `aria-*` or `data-*` on the same element. Use theme-independent enum variants for health and rarity. Never persist resolved hex values in Studio preferences or use a game-supplied color as a control style.

## Color

The dark theme is ink with a plum tint. The light theme uses cool paper and white panels. Each status row lists foreground followed by its `-soft` background. Semantic names describe the job the color does.

| CSS role | Dark | Light | Use |
|---|---|---|---|
| `--canvas` | `#111018` | `#F6F5FA` | Workspace, fields and console bed |
| `--surface` | `#1B1A25` | `#FFFFFF` | Navigation, cards, menus and dialogs |
| `--raised` | `#262435` | `#EFEDF6` | Hover, inset toolbar and secondary grouping |
| `--selected` | `#372B50` | `#E9E1FF` | Current route, row or option, with a mark |
| `--text` | `#F6F5FC` | `#1D1A2C` | Titles, body and values |
| `--muted` | `#B5B2C9` | `#57536B` | Metadata, axes, hints and unavailable labels |
| `--accent` | `#C5ACFF` | `#5E36AE` | Underlined links, active labels and keyboard focus |
| `--action` | `#FFDB66` | `#FFDB66` | Primary button and brand mark |
| `--action-hover` | `#FFE590` | `#FFE590` | Hovered primary button |
| `--action-pressed` | `#F2C34E` | `#F2C34E` | Depressed primary button |
| `--on-action` | `#241B08` | `#241B08` | Text and icon on any primary fill |
| `--border` | `#363347` | `#DCD9E7` | Decorative rule or panel edge |
| `--edge` | `#827D9C` | `#77728D` | Input outline, resize handle or required boundary |
| `--success` | `#70E2B1` / `#17382F` | `#086244` / `#D9F6EB` | Healthy, acknowledged or complete |
| `--warning` | `#FFC180` / `#402D21` | `#87440D` / `#FFF0D7` | Degraded, delayed or needs review |
| `--danger` | `#FF99A8` / `#462431` | `#AB2342` / `#FFE5EB` | Failed, blocked or destructive |
| `--info` | `#8FCBFF` / `#1E334C` | `#195893` / `#DFEFFF` | Starting, queued or informational |

Use `--focus`, an alias of `--accent`, on an uninterrupted neutral surround. Use `--action-edge` for the 1px primary button edge. It matches the fill at rest in dark mode and uses dark ink in light mode. Disabled controls retain full-contrast muted text on canvas. Links keep an underline outside navigation. Use `--accent` on `--selected` for text selection. A soft status fill only takes the corresponding status ink. Keep longer explanations on the adjacent neutral surface.

### Data visualization

| Mark | Dark | Light | Line / symbol | On surface, dark / light |
|---|---|---|---|---|
| `--series-1` | `#B098FF` | `#7451C2` | Solid / circle | 7.19 / 5.68 |
| `--series-2` | `#56D6D1` | `#007A78` | 6–3 dash / square | 9.77 / 5.18 |
| `--series-3` | `#F7A4DC` | `#AA427F` | 2–3 dot / triangle | 9.25 / 5.53 |
| `--series-4` | `#9CCAFD` | `#236AAC` | 10–3 dash / diamond | 10.06 / 5.63 |
| `--series-5` | `#EFD080` | `#976812` | 6–2–2–2 dash / cross | 11.47 / 4.88 |
| `--series-6` | `#C0D87E` | `#52770F` | 10–3–2–3 dash / plus | 10.95 / 5.24 |

Use slot 1 for a single quantity. Assign categorical series a stable slot by identity across filtering and reordering. When more than six are needed, split into labeled small multiples. Use a shared baseline and explicit units for quantities. Start bars at zero. If a line chart uses a narrower domain, label both limits. For missing data leave a gap and expose “No sample” in the table.

Plot only on `--surface`. Keep the axis labels and legend text on plain surface, using `--muted` and `--text`. Series ink is for marks. Use the dash patterns above in CSS pixels and distinct symbols when lines overlap. Use 2.5px chart strokes, 1.75px sparks and a 1px dashed decorative grid. An optional vertical fill fades the first series from 26% under the line to 0% at the baseline. Never depend on this gradient to convey a value. Provide keyboard inspection and a data table with the same samples. Do not animate a chart back from zero on refresh.

### Items and chat

Rarity is an Atoll content convention. Label the tier next to an item glyph. Reserve health dots for operational status. On neutral surfaces, `--rarity-common` maps to `text`, `uncommon` to `success`, `rare` to `info`, `epic` to `accent`, `legendary` to `warning` and `mythic` to `danger`. Each inherits the exact corresponding contrast row below. An unrecognized tier shows its plain name in `--text`.

Preserve the following named colors in game content. The vocabulary and values come from `o7studios/cosmetics-3d/src/text/killMessage.ts:24–46`. In CSS use `--chat-` plus the name with underscores replaced by hyphens. Normalize `grey` and `dark_grey` to their gray spellings when looking up a swatch. Leave original messages intact.

In support, moderation and logs, render the transcript in Studio ink and show a small swatch with a text name. For an isolated color sample, use the opaque backing below in either theme. Never apply arbitrary inline colors or formatting to the working transcript. For an unknown color, show a swatch and its escaped value in ordinary Studio text.

| Chat attribute | sRGB | Sample backing | Contrast |
|---|---|---|---|
| `black` | `#000000` | `--chat-white` | 21.00:1 |
| `dark_blue` | `#0000AA` | `--chat-white` | 13.29:1 |
| `dark_green` | `#00AA00` | `--chat-black` | 6.75:1 |
| `dark_aqua` | `#00AAAA` | `--chat-black` | 7.33:1 |
| `dark_red` | `#AA0000` | `--chat-white` | 7.75:1 |
| `dark_purple` | `#AA00AA` | `--chat-white` | 6.38:1 |
| `gold` | `#FFAA00` | `--chat-black` | 11.00:1 |
| `gray` | `#AAAAAA` | `--chat-black` | 9.04:1 |
| `dark_gray` | `#555555` | `--chat-white` | 7.46:1 |
| `blue` | `#5555FF` | `--chat-white` | 5.09:1 |
| `green` | `#55FF55` | `--chat-black` | 15.82:1 |
| `aqua` | `#55FFFF` | `--chat-black` | 17.13:1 |
| `red` | `#FF5555` | `--chat-black` | 6.68:1 |
| `light_purple` | `#FF55FF` | `--chat-black` | 8.00:1 |
| `yellow` | `#FFFF55` | `--chat-black` | 19.69:1 |
| `white` | `#FFFFFF` | `--chat-black` | 21.00:1 |

## Typography

Dimensions and tracking below are CSS pixels at a 16px root. Font size and tracking scale with the user's root size. The fallback stacks in the tokens allow the specimen to run offline. Prefer locally served fonts in Studio. Keep game resource fonts inside game previews.

| Style | Family | Size / line | Weight | Tracking | Use |
|---|---|---|---|---|---|
| `display` | Space Grotesk | 48 / 56 | 700 | -1.5 | Welcome and specimen title |
| `metric` | Space Grotesk | 32 / 40 | 600 | -0.8 | Tile values, tabular figures |
| `title` | Space Grotesk | 28 / 36 | 700 | -0.7 | Page title |
| `heading` | Space Grotesk | 20 / 28 | 600 | -0.4 | Section and modal titles |
| `subhead` | Geist | 16 / 24 | 600 | -0.2 | Card heading |
| `lead` | Geist | 16 / 24 | 400 | 0 | Introductory copy |
| `body` | Geist | 14 / 20 | 400 | 0 | Rows, messages and forms |
| `label` | Geist | 14 / 20 | 600 | 0 | Controls and field names |
| `code` | Geist Mono | 13 / 20 | 400 | 0 | Commands, IDs and coordinates |
| `caption` | Geist | 12 / 16 | 500 | 0 | Timestamps, hints and badges |
| `eyebrow` | Geist Mono | 12 / 16 | 600 | 1 | Short group headings, uppercase |

Use `font: var(--type-body)` with `letter-spacing: var(--tracking-body)`, substituting the same style name in both properties. Set `font-variant-numeric: tabular-nums` for measurements, time, counts and tables. Align decimals by column. Keep prose to 60–72 characters per line. Break long identifiers before they force page overflow and allow exact copying. Use monospace for commands and values where character identity matters. Limit uppercase to brief group labels. At narrow widths, step display down to title and wrap page actions below their heading.

## Layout and spacing

Work from 4px. Use 2px for optical alignment and 6px between a field and its hint. Use 8px between related controls, 12px inside dense groups, 16px between columns, 20px inside cards, 24px between sections and 32px around desktop work. Reserve 40, 48, 64 and 80px for larger separations. The numeric suffix multiplies 4px. `--space-half` is 2px and `--space-1h` is 6px.

| Viewport | Navigation | Grid | Gap | Page gutter |
|---|---|---|---|---|
| ≥1200px | 224px sidebar | 12 | 16px | 32px |
| 768–1199px | 64px rail | 8 | 16px | 24px |
| <768px | 288px drawer capped to viewport | 4 | 12px | 16px |

The 60px bar spans the workspace. Center ordinary content up to 1600px. Editors use the available width with an 8px spatial grid, 44px toolbar and optional 320px inspector. Reserve 384px for a docked Copilot and 240px for a timeline. Measure the remaining space before opening another pane. Fold secondary panes into drawers when a readable primary pane no longer fits. Use logical inline and block properties. Keep wide tables, code and timelines in their own named scroll regions.

## Shape, depth and icons

| Surface | Corner | Treatment |
|---|---|---|
| Keycap, code chip | 4px | Raised fill, decorative hairline |
| Control, nav row | 8px | 1px meaningful edge on fields or outlined controls |
| Card, menu | 12px | Flat card, floating menu with `--shadow-menu` |
| Modal | 16px | `--shadow-dialog` over `--scrim` |
| Status pill | 999px | Opaque tint, icon and label |

Use one 1px divider between adjacent panes. Avoid nested outlines. Menu shadow is `0 8px 24px -4px` in `#0C091B` at 42% dark or 16% light. Dialog shadow is `0 20px 64px -12px` in the same ink at 60% or 24%. Scrims use that ink at 68% or 44%. Every floating text surface is opaque. Layer values from back to front are base 0, sticky 10, popover 20, scrim 30, dialog 40 and toast 50. Keep dialog-owned UI in its own stacking context.

Draw interface icons on a 24×24 viewBox with a 2-unit safe inset, 1.8-unit `currentColor` strokes and round joins and caps. Use 16px inline, 20px in navigation and 24px for feature or empty-state glyphs. Mirror directional arrows in right-to-left layouts. Keep universal media and coordinate symbols fixed. Decorative SVGs use `aria-hidden="true"`. Name icon buttons by action and provide a tooltip on hover and focus. Pair operational marks with words, such as a check for Healthy, triangle for Degraded, cross for Failed and clock for Starting.

## Motion

| Duration | Purpose | Movement |
|---|---|---|
| Fast · 120ms | Hover, edge, press | Color change, optional 1px press |
| Base · 180ms | Menu, tooltip, toast | Fade and translate up to 4px |
| Slow · 240ms | Drawer, inspector | Translate from its edge up to 16px and fade |
| None · 0ms | Live readings, direct manipulation, reduced motion | Show final state immediately |

Enter with `cubic-bezier(.2,0,0,1)` and exit with `cubic-bezier(.4,0,1,1)`. Never delay input, focus or layout until an animation ends. Respect `prefers-reduced-motion` in CSS and the Rust animation loop. Stop automatic camera movement, shimmer, looping indicators and chart reveals. Provide explicit play, pause and single-frame controls for authored animation. Write “Saving” or “Reconnecting” even when a progress icon moves.

## Contrast and accessibility

Target [WCAG 2.2 AA](https://www.w3.org/TR/WCAG22/). Apply [4.5:1 for text](https://www.w3.org/TR/WCAG22/#contrast-minimum) at every size and [3:1 for required graphical cues](https://www.w3.org/TR/WCAG22/#non-text-contrast) against their adjacent surface. This guide keeps the stricter text threshold even for large or disabled type. Decorative borders, gradients, art and shadows carry no essential information.

The matrices enumerate the permitted pairings. Each number is the contrast ratio to 1, rounded to two decimals after checking the unrounded result. A dash means no pairing is defined. Status ink in the last column uses only its own soft background. Focus, links, selected text and rarity aliases use their underlying row. All disabled, placeholder and secondary labels use the muted row. Chat sample ratios are in [Items and chat](#items-and-chat).

| Dark theme ink | canvas | surface | raised | selected | matching soft |
|---|---|---|---|---|---|
| `text` | 17.45 | 15.88 | 13.98 | 11.94 | — |
| `muted` | 9.16 | 8.33 | 7.34 | 6.27 | — |
| `accent` | 9.65 | 8.78 | 7.73 | 6.60 | — |
| `success` | 11.88 | 10.81 | 9.52 | 8.13 | 8.03 |
| `warning` | 11.87 | 10.80 | 9.52 | 8.12 | 8.17 |
| `danger` | 9.34 | 8.50 | 7.48 | 6.39 | 6.66 |
| `info` | 10.94 | 9.95 | 8.77 | 7.48 | 7.44 |

| Light theme ink | canvas | surface | raised | selected | matching soft |
|---|---|---|---|---|---|
| `text` | 15.66 | 16.99 | 14.65 | 13.49 | — |
| `muted` | 6.78 | 7.36 | 6.35 | 5.84 | — |
| `accent` | 7.40 | 8.03 | 6.93 | 6.38 | — |
| `success` | 6.81 | 7.39 | 6.38 | 5.87 | 6.45 |
| `warning` | 6.76 | 7.34 | 6.33 | 5.83 | 6.53 |
| `danger` | 6.35 | 6.88 | 5.94 | 5.47 | 5.79 |
| `info` | 6.77 | 7.35 | 6.34 | 5.83 | 6.27 |

| Both themes | action | action-hover | action-pressed |
|---|---|---|---|
| `on-action` | 12.61 | 13.65 | 10.27 |

For non-text boundaries, `--edge` against canvas, surface, raised and selected measures **4.83, 4.39, 3.87, 3.30** dark and **4.23, 4.59, 3.96, 3.64** light. The `--focus` ring uses the accent ratios above. Keep 2px of neutral space between a control and its 2px ring. The decorative `--border` cannot substitute for either. Use system colors for outlines, active indicators and controls in forced-colors mode.

To reproduce the [relative luminance calculation](https://www.w3.org/TR/WCAG22/#dfn-relative-luminance), divide each sRGB byte by 255. Linearize channel `c` as `c / 12.92` when `c ≤ 0.04045`, otherwise `((c + 0.055) / 1.055)^2.4`. Compute `L = 0.2126R + 0.7152G + 0.0722B`. Divide the larger `L + 0.05` by the smaller. Recompute from the final opaque colors when changing a token. Do not place labels on arbitrary blended backgrounds.

### Release checks

- Navigate from the skip link through the page, menus and dialogs by keyboard. Verify focus return, visible focus under sticky UI, logical order, Escape and a way out of every canvas. Give drag operations equivalent buttons or numeric inputs.
- Keep targets at least 32px square on desktop and 44px on coarse pointers. Keep labels and accessible names aligned. Use a persistent inline error with a correction and a link from any error summary.
- Check dark, light, forced colors and reduced motion. Test at 200% text size and 320 CSS pixels wide. Verify wrapping with long translations. Allow the user to pause a stream without losing their reading position.
- Test screen-reader names, values, busy and selected states. Announce state changes once, batch high-frequency counts and provide a quiet equivalent to live charts and game previews. Never send every tick or log line into a live region.
- Check that undo, review and confirmation match the scope of the operation. Verify permissions at execution time. A passing color matrix alone cannot establish accessibility for a running application.
