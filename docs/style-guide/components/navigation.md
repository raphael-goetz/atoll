# Studio navigation

Mount one `AppShell` inside [the UI root](foundation.md). A host serving the stylesheet separately can put `class="ui"` on the application root. Keep the shell mounted between routes. Pass the committed URL as `route`, the page name as `title`, and only the destinations and commands the operator may read. Keep permissions and write confirmation in the operation owner.

The shell puts a skip link first. Its target is the single page heading. The header spans the workspace and sidebar, so the centered links stay put when the rail changes width. A second line keeps the current location, environment and connection visible. On phones the network replaces the breadcrumb trail in this line. The sheet includes parent pages.

## Header and sidebar

- `TopBar` takes an optional `wordmark` element. The default pairs a 32px `IslandMark` with a 16px `AtollWordmark`. Both are decorative and share the accessible text “Atoll Studio”. The main action opens command search. Ctrl+K and Command+K also open it outside modal dialogs.
- Keep network and group names, accordion titles, completed steps and view choices short. Their buttons show one line. If space runs out, the label keeps its full accessible text and the button provides a native tooltip.
- The unscrolled bar uses a translucent canvas. Scrolling the main pane switches it to an opaque band. When using the bar alone, update `scrolled` from the scroll owner.
- Supply `groups` to share one directory between Explore and the mobile sheet. Set `descriptions` to a map from destination URL to short, localized descriptions. Standard glyphs have fallback copy. Other links fall back to their group name. The optional settings link also appears in the directory.
- `tools` replaces the default Copilot and Activity actions. The slot moves into the mobile sheet while it is open. Keep durable state in the owner. A standalone bar without `groups` delegates mobile navigation to the existing `on_menu` callback. Pass `external_menu_open` for its expanded state and `sidebar_id` for the desktop toggle's target.
- `Sidebar` uses stable group IDs under its `id` prefix. Groups scroll independently of the settings footer. The current link gets a filled band, a leading rule and `aria-current="page"`. The rail keeps all links available and restores disclosure state when expanded. Set `show_brand` to false when the header already provides a wordmark.
- Provide `ShellNavigation` in context for client-side routing. Sidebar, directory, breadcrumb and pagination links keep their real URLs for copying and modified clicks. On committed navigation the shell focuses the new heading.

## Available space

The header occupies its natural height. The sidebar, main and docked inspector share the remaining viewport height and scroll independently. Keep wide data in a named scroll region. Use the existing `ui-grid` for responsive columns within the main pane.

| Viewport | Navigation | Grid and gutter | Inspector | Main width before padding |
| --- | --- | --- | --- | --- |
| 320 px | Sheet | 4 columns, 16 px | On demand | 320 px |
| 390 px | Sheet | 4 columns, 16 px | On demand | 390 px |
| 768 px | 64 px rail | 8 columns, 24 px | On demand | 704 px |
| 1024 px | 64 px rail | 8 columns, 24 px | Docked | 640 px |
| 1440 px | 224 px sidebar | 12 columns, 32 px | Docked | 896 px |

The table assumes an inspector was supplied and the desktop sidebar starts expanded. Omit `inspector` to give its space to the page. A workspace of at least 880 px can dock the 320 px panel while leaving 560 px for the page. Narrower workspaces start with a closed drawer. The heading action uses `inspector_title` and toggles the panel. Store the selected entity and draft outside the panel. Static renders stack a supplied inspector below the page when it cannot dock.

## Choosing a component

| Component | Owner supplies | Behavior |
| --- | --- | --- |
| `SkipLink` | Bare target ID and optional label | Appears on focus. Give the target `tabindex="-1"` if necessary. |
| `Breadcrumbs` | Ordered ancestors and current name | Parents are links. The current page is text. Give repeated landmarks distinct labels. |
| `Pagination` | One-based `current`, page count `total` and a pure `href` builder | Keep filters in URLs. Ends and nearby pages stay visible with gaps. Narrow containers show arrows and the current position. Zero pages yields an empty message. |
| `Accordion` | Unique ID prefix, keyed items and optional `initially_open` keys | Single mode allows zero or one open panel. Multiple mode toggles independently. Closed bodies stay mounted and hidden. |
| `ui-disclosure` class | A native `details` with a short `summary` | Shows one optional detail inside a card or pane, with the same accent label as **View data**. Use `Accordion` for a stack of panels. |
| `SegmentedControl` | Named choices, selected key and `on_select` | A controlled radio group selects a local view. Update the selected key on each change. Use tabs for distinct tab panels. |
| `Stepper` | Ordered names and a zero-based current index | The active step has `aria-current="step"`. An index equal to the step count marks completion. Only completed steps with `on_revisit` can be revisited. |
| `Timeline` | Named `ReadState<Vec<TimelineEvent>>` in reading order | Cards pair across a center rule at 768 px of available width. Use `stacked` for one column. Include a time zone in timestamps and a safe next action on failure. |

## Keyboard and review

Tab follows the visual order. Enter activates links. Enter or Space toggles a disclosure. Up and Down wrap among visible destinations or enabled accordion headers. Home and End reach the boundaries. In Explore, Down or Up opens the first or last link. Escape closes Explore and returns focus to its trigger. The mobile sheet and floating inspector use the shared drawer's focus trap and dismissal behavior. View choices use a single tab stop and select with all four arrows.

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. Compare both themes, the rail and the open sheet. Check narrow widths with long names and 200% text sizing. In a running Studio session verify focus return, modified links, scroll behavior, reduced motion and forced colors. Static gallery controls illustrate states and do not run handlers.
