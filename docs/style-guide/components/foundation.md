# Foundation

[Component index](../components.md) · [Palette and type](../README.md) · [Specimen](../../../design/specimen.html)

## Mounting and themes

Use `UiRoot { theme, children }` once. The default is `Theme::Dark`. It embeds the stylesheet, scopes the palette and applies the theme to the browser viewport. A host with a strict style policy can serve `atoll_ui::stylesheet()` as a separate file and put the `ui` class on the body. Keep [fonts](../../../design/fonts/README.md) beside the sheet in `fonts/`, or beside the document when embedding the styles. The Studio packager hashes each font and rewrites the CSS URLs.

`ThemePicker { preference, on_change }` is a native select named “Theme”. It exposes Dark, Light and System through `ThemePreference`. The owner updates the preference and supplies the matching `data-theme` value on the document. System tracks OS changes through a media query. Use an explicit palette on previews inside the app. A theme preview must never overwrite a saved preference.

`ThemeToggle { theme, on_change }` is a button named for the next palette. Enter or Space requests the alternate `Theme`. Reflect the chosen value in the owner's signal. For standalone browser apps, `Theme::restore` reads an explicit binary choice and `Theme::choose` applies and saves it. Keep the live choice usable if storage is blocked.

## Utilities

| Class | Purpose |
|---|---|
| `ui-page`, `ui-band` | Ordinary canvas or alternating full-width section with text ink |
| `ui-display` | Large display treatment on a short title |
| `ui-caption`, `ui-eyebrow` | Uppercase secondary text and short group labels |
| `ui-pixel-shadow` | Hard offset shadow on light pixel lettering |
| `ui-pixelated` | Keep sprite edges sharp when magnifying an image |
| `ui-row`, `ui-stack` | Wrapping row or vertical stack |
| `ui-sr-only` | Text for assistive technology where a visible label would repeat information |

## Marks and icons

Use `StudioBrand {}` for the compact identity in the shell and sign-in header. It pairs a 32px island with a 16px wordmark and exposes a single “Atoll Studio” name.

`IslandMark { size }` is decorative and defaults to 32px. Its 16 × 16 grid shows a palm, sun, shore and waves. Give a mark-only link its own accessible name. `AtollWordmark { size }` uses the height in pixels and a 36 × 8 grid. The default is 24px high. Its accessible name is “Atoll”. Set `decorative: true` only if nearby text or a named parent already supplies that name.

| Height | Island width | Wordmark width |
|---|---|---|
| 16px | 16px | 72px |
| 24px | 24px | 108px |
| 32px | 32px | 144px |
| 48px | 48px | 216px |

`Icon { glyph, size }` renders a decorative 24-unit stroke drawing in the current text color. Use 16px inline, 20px in navigation and 24px in features. Directional arrows mirror in right-to-left layouts. Name the containing action and give icon-only controls an explanation on both hover and focus.
