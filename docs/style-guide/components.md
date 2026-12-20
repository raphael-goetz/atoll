# Component index

[Style guide](README.md) · [Screen layouts](screens.md) · [Specimen](../../design/specimen.html)

Start with the task the user needs to complete. These pages describe the components that own each interaction, their states and their accessibility requirements.

| Family | Use it for | Gallery anchor |
|---|---|---|
| [Foundation](components/foundation.md) | Themes, type, the island mark, wordmark and icon set | `#foundation`, `#icons` |
| [Controls](components/controls.md) | Buttons, form fields, choices, toggles, tabs and validation | `#controls` |
| [Advanced forms](components/forms.md) | Dates, time, colors, file selection, tags, multiple choices, inline edits and error summaries | `#forms` |
| [Display and feedback](components/display.md) | Cards, tags, badges, alerts, avatars, progress, empty states and loading states | `#display` |
| [Tables and charts](components/data.md) | Tables, numeric readings, charts, sparklines and counters | `#data` |
| [Network operations](components/network.md) | Player flow, instance health, load, uptime, queues and capacity | `#network` |
| [Navigation](components/navigation.md) | App shell, navigation, breadcrumbs, pagination, steps and timelines | `#navigation` |
| [Overlays and toasts](components/overlays.md) | Dialogs, drawers, confirmation, menus, command search and transient notices | `#overlays` |
| [Panes](components/panes.md) | Editing code, issuing console commands and reading live logs | `#operations` |
| [Content editors](components/editor.md) | Writing Markdown, reviewing revisions, inspecting JSON and editing configuration rows | `#editor` |
| [Support and moderation](components/comms.md) | Conversations, ticket queues, reports, sanctions and notifications | `#comms` |
| [Page sections](components/sections.md) | Heroes, feature rows, grids, marquees, media and page footers | `#sections` |
| [Game maker](components/game.md) | Inventories, chat, HUD previews, player heads and game asset cards | `#game` |
| [Motion and media](components/motion-and-media.md) | Reveals, edge blur, links, transitions, carousels, image inspection and video | `#motion` |

## Gallery

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. The top links select desktop, 390px and 320px previews in dark and light. Each family has a linked summary card at the top. **Filter families** narrows the desktop sidebar by topic. On smaller screens the same choice filters the cards. Choose **All families** to reset. The examples stay available at their original anchors. Open a standalone page such as `target/ui-gallery/dark.html#controls` for direct links and other widths. Use `#viewport` to see the CSS viewport.

The gallery uses static Dioxus rendering and fictional records. The native filters work offline. Application callbacks are inactive. Use a mounted application to check keyboard behavior, focus return and asynchronous updates. Register a family with one `Family` entry in [the gallery](../../xtask/examples/ui-gallery.rs). Its stable anchor, title, icon, example function, short description and topic populate both indexes and the corresponding section.
