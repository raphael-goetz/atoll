# Component index

[Style guide](README.md) · [Screen layouts](screens.md) · [Specimen](../../design/specimen.html)

Start with the task the user needs to complete. These pages describe the components that own each interaction, their states and their accessibility requirements.

| Family | Use it for |
|---|---|
| [Foundation](components/foundation.md) | Mounting the stylesheet, switching themes, applying type and rendering the mark, wordmark and icons |
| [Controls](components/controls.md) | Buttons, form fields, choices, toggles, tabs and validation |
| [Overlays and feedback](components/overlays.md) | Dialogs, drawers, confirmation, menus, command search and toasts |
| [Display](components/display.md) | Cards, tags, badges, alerts, avatars, progress, empty states and loading states |
| [Data](components/data.md) | Tables, numeric readings, charts, sparklines and counters |
| [Navigation](components/navigation.md) | App shell, navigation, breadcrumbs, pagination, steps and timelines |
| [Panes](components/panes.md) | Editing code, issuing console commands and reading live logs |
| [Sections](components/sections.md) | Heroes, feature rows, grids, marquees, media and page footers |

## Gallery

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. The top links select independent desktop, 390px and 320px documents in dark and light. The sidebar or the narrow layout's section index jumps to a family. Open `dark.html` or `light.html` directly for other widths. Append `#viewport` to see the actual CSS viewport.

The gallery uses static Dioxus rendering and fictional records. Application callbacks are inactive. Use a mounted application to check keyboard behavior, focus return and asynchronous updates. Register a family with one `Family` entry in [the gallery](../../xtask/examples/ui-gallery.rs). Its stable anchor, title, icon and example function populate both indexes and the corresponding section.
