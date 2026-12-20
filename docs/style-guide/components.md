# Studio components

These are implementation decisions for Atoll Studio. Use the [token source](../../design/tokens.json) and its [CSS projection](../../design/tokens.css). The [guide](README.md) defines permitted color pairs and the [screen patterns](screens.md) show how these parts fit together. Dimensions below are CSS pixels at the default text size. Set heights as minimums for text-bearing elements. Let translated labels, enlarged text and validation messages expand their containers.

## Shared contract

### Rendering in Dioxus

- Give each reusable component typed props for its value, variant, size, accessible name and available actions. Emit typed intents such as `SelectGroup(group_id)` and `SaveDraft(revision)` to its owner. Keep server state and the current route there. Keep transient state such as a highlighted option, open menu or pointer drag in a local signal.
- Key rows, messages, tabs and graph nodes by stable IDs. Retain the focused DOM node across refreshes. If it disappears, focus the next surviving sibling, then the previous one, then the section heading with `tabindex="-1"`. Carry the invoking element through open and close events.
- Model reads as `Loading`, `Empty`, `Ready`, `Stale` or `Failed`. Reserve the final layout while loading, mark its region busy and hide skeleton shapes from assistive technology. Keep the last good data visible on reconnect with “Last updated” and a time. Offer Retry in place. Never replace missing metrics with zero.
- Model writes as idle, pending, succeeded, failed or conflicted. Preserve edits and scope while pending, suppress duplicate submissions and ignore out-of-date replies by request ID. A version conflict opens a comparison with the saved revision. Require an explicit resolution before retrying.
- Gate each action by capability and check authorization again at the server. Hide information the viewer may not read. Explain unavailable actions beside disabled controls when the reason is safe to show. Show the environment, affected scope and expected effect before a destructive command. Only announce completion after acknowledgment.
- Prefer native controls, links and headings. Keep route changes in links and operations in buttons. Use one DOM focus target per composite widget and move its active child with arrow keys. Handle a shortcut only when its owner has focus, except the global command shortcut. Ignore composition events, editable targets for unmodified shortcuts and events already handled by a child. Escape closes only the topmost interaction.

### Geometry, type and paint

Read a type name such as **label** as `font: var(--type-label)` with `letter-spacing: var(--tracking-label)`. Use **body** unless a component overrides it. Use tabular numerals for measurements and time. Map spacing to `--space-*` in 4px units, including `--space-half` for 2 and `--space-1h` for 6. Use border-box sizing throughout.

| Control size | Minimum height | Horizontal padding | Icon and label gap | Typical use |
| --- | ---: | ---: | ---: | --- |
| Small · `--size-sm` | 32 | 12 | 8 | Toolbars, table actions |
| Medium · `--size-md` | 36 | 14 | 8 | Default buttons and fields |
| Large · `--size-lg` | 44 | 16 | 8 | First-run actions, touch |

Make icon-only buttons square. Give every target at least 32 × 32, or 44 × 44 on a coarse pointer. Enlarge the hit area and row pitch together. Do not overlap neighboring targets. Use 24-unit SVGs with round joins, round caps, 1.8-unit strokes and `currentColor`. Render at 16 in controls, 20 in navigation and 24 in empty states. Hide decorative SVGs from the accessibility tree. Name icon-only controls and expose the same label on hover and keyboard focus.

| Role | Rest | Hover | Press or current state |
| --- | --- | --- | --- |
| Neutral interactive row | Parent surface, `--text` | `--raised` | `--selected`, `--accent` and a visible mark |
| Neutral control | `--surface`, `--text`, 1px `--edge` | `--raised`, `--accent` edge | `--selected`, `--accent` edge |
| Primary action | `--action` | `--action-hover` | `--action-pressed` |
| Destructive action | `--danger-soft`, `--danger` text and edge | Add an inset 1px danger stroke | Increase inset stroke to 2px |
| Disabled control | `--canvas`, `--muted`, 1px `--border` | Unchanged | Inert |

Use only `--on-action` for primary labels and icons. Reserve a 1px `--action-edge` border, which resolves to `--on-action` in light mode. Pair each status foreground only with its matching soft fill or a neutral surface. Use `--border` for decorative dividers and `--edge` wherever a boundary carries meaning. Use `--radius-control` (8) on controls. Disabled states replace variant colors. Avoid fading a whole element with opacity.

Show a 2px `--focus` outline with a 2px offset on every keyboard focus target, including current and invalid items. Reserve a 4px neutral surround so outlines stay visible. Scroll focused items clear of sticky bars. Use native `disabled` where possible. If an unavailable item must stay discoverable, set `aria-disabled`, explain it with `aria-describedby` and block activation from both keyboard and pointer.

Use `--motion-fast` (120ms) for color and edge changes, `--motion-base` (180ms) for popovers and `--motion-slow` (240ms) for drawers. Use `--ease-standard` on entry and `--ease-exit` on dismissal. Under reduced motion, apply the final state immediately and replace spinning or pulsing indicators with a static icon and text. Direct manipulation always tracks the pointer immediately.

## Navigation

### App shell

Put a skip link first, then the primary navigation, top bar and a single main landmark with one page title. Use a two-column grid with a fixed-width navigation track and a `minmax(0, 1fr)` workspace, occupying at least `100dvh`. Paint the workspace `--canvas`. Center ordinary content up to `--layout-main` (1600). Editors may fill the workspace. Keep one main scroll owner per view and give any independent scroll region a visible name.

| Viewport | Navigation | Content grid | Gap | Side gutters |
| --- | --- | --- | ---: | ---: |
| 1200 and up | `--layout-sidebar` 224, collapsible | 12 columns | 16 | 32 |
| 768–1199 | `--layout-rail` 64 | 8 columns | 16 | 24 |
| Below 768 | Temporary `--layout-drawer` 288 | 4 columns | 12 | 16 |

Use `--layer-base` (0) for ordinary content, `--layer-sticky` (10) for pinned headers, `--layer-popover` (20) for menus, `--layer-scrim` (30), `--layer-dialog` (40) and `--layer-toast` (50). Mount nested menus and feedback inside their owning dialog. Inert background controls while a modal is open. On a committed route change, close transient panels and focus the destination title.

### Sidebar navigation

Use `--surface`, a 1px end divider and a 60px brand row. Place grouped route links below the brand and pin settings below the scrollable groups. Inset the list 12. Give groups 20 between them and an **eyebrow** heading. Rows are 40 high with 12 horizontal padding, 12 gap, a leading icon, **label** and optional **caption** count. Use a neutral row with control radius. Mark the current route with `aria-current="page"` and a 3px inset accent bar. Keep alert counts separate from current-route styling.

In the rail, center the same icons in 40px targets and keep names available to assistive technology. Use Tab through links and Enter to navigate. Group disclosures are buttons with `aria-expanded` and `aria-controls`. Preserve the desktop collapse choice. On mobile, constrain the drawer to the available width, close after navigation and use the drawer's focus rules on cancellation.

### Top bar

Pin a `--layout-bar` (60) header to the top of the workspace. Use `--surface`, a 1px bottom divider, the page gutters and a 12px gap. Order the menu toggle, workspace switcher, breadcrumb navigation, environment label, flexible spacer, command trigger with shortcut hint, then Copilot and activity actions. Keep the current crumb in **label**, ancestors in **body** and separators muted. Use a 36px trigger and 32px minimum icon actions.

When space runs out, collapse intermediate crumbs into a named menu, then collapse search to its icon and move secondary actions to More. Keep the environment visible before any write. Replace connection-dependent actions with disabled controls and show a labeled stale indicator when the connection drops.

### Command palette

Open from the top bar or Ctrl/Command + K. Record the invoking element. Use a labeled modal up to `--layout-palette` (640) wide, with 16px viewport margins and a maximum height of `min(560px, 80dvh)`. Put a 44px search field above a scrolling grouped list, then a 36px keyboard hint row. Options are 40 high with a 16px icon, **label**, muted context and optional shortcut. Use the dialog surface, neutral rows and a check or arrow on the active result.

Keep focus in a combobox with `aria-controls`, `aria-expanded` and `aria-activedescendant` pointing into its listbox. Start with recent permitted destinations. Filter on input, discard superseded responses and announce the result count politely. Up/Down move the active result, Enter chooses it, Escape closes and restores focus. Show “No commands found” and Clear for an empty match. An operation requiring approval opens a scoped review dialog. A navigation result focuses its new heading.

## Controls

### Buttons

Lay out optional leading icon, **label** and optional trailing disclosure. Use the shared size table and center the contents. Use a primary action for the main next step, a neutral control for alternatives, a borderless neutral row for quiet actions and the destructive variant for confirmed destructive operations. Use a real button with explicit type. Space and Enter activate it. A toggle exposes `aria-pressed`, a check and the selected treatment. A menu trigger exposes its expanded state.

While pending, hold the width, replace the leading icon with a progress indicator, set `aria-busy` and prevent another activation. Keep a readable verb such as “Saving”. On failure retain the original label, restore activation and place the error near the action. Keep focus on the trigger unless a new view opens.

### Inputs

Stack a visible **label**, a 6px gap, the field, then a 6px gap and **caption** hint or error. Connect label and description by stable IDs. Mark required fields in text and in the native control. Use **body** on `--canvas`, a 1px `--edge` border and the shared dimensions. Use `--muted` for examples and unit suffixes. Reserve 16px plus 8px gap for an icon. Give a clear action its own full hit area. Textareas start at four lines with 8px block padding and allow vertical resizing.

On hover strengthen the edge to `--accent`. Focus adds the shared outline. Read-only values remain selectable with a lock and “Read only”. Validate on blur and submission, then recheck corrected fields on input. Invalid fields keep their values and show `aria-invalid="true"`, a danger edge and a written correction in `--danger`. On failed submission focus the first invalid field. Keep the hint available if the correction depends on it.

### Selects

Use a labeled native select for a short flat list. For filtering, place a combobox with a trailing chevron inside the same field geometry. Open a `--surface` listbox 4px below the field, at least trigger width, up to 320 high, with 4px padding, a 1px edge, panel radius and `--shadow-menu`. Flip above if needed and constrain to the viewport. Rows are 36 high with 12px inline padding. Hover uses raised, the active option has an inset focus line and the committed option has a check, `aria-selected` and selected fill.

Down opens, Up/Down move, Enter commits, Escape discards the highlight and Tab exits without committing a provisional value. Keep focus on the combobox and track the active descendant. Skip disabled choices. Keep the saved label visible while options load. Show progress, an empty result with Clear or a failure with Retry outside the listbox. Preserve the committed value if a refresh fails.

### Tabs

Use a named tablist, 40px tab buttons with 12px inline padding and an 8px gap, then a 1px bottom divider. Use **label** with muted inactive text, raised hover and selected press. Show the active tab in accent with a 2px accent underline and `aria-selected="true"`. Link every tab to its labeled tabpanel. Only the active focus stop has `tabindex="0"`.

Left/Right wrap over enabled tabs, Home/End reach the extremes and Enter/Space activate. Keep focus on the tab, then Tab into the panel. Load expensive panels after activation and put errors inside the affected panel. On narrow layouts scroll the strip horizontally and reveal the focused tab. Use links with current-page semantics for separate routes.

## Data and status

### Tables

Use a named table with a caption, column headers, row headers for identifiers and a real link in the primary cell. Above it put the heading, result count and filters in a wrapping 44px toolbar. Use an opaque sticky `--surface` header 40 high with **caption** text. Rows are 44 high, or 36 in compact mode, with 16px inline padding and 1px decorative dividers. Align names left and numbers right. Keep units in the heading. Put a 32px action menu at the end.

- Use neutral row hover only on actionable rows. A checkbox selects multiple records, a radio selects a single target. Pair selection with the marked control and `--selected` fill. Keep row links, menus and selection controls independent. Scope Select all to the visible page and name that scope.
- Put a button inside a sortable header and `aria-sort` on the sorted header. Toggle ascending and descending on activation. Preserve the active header and announce the new sort and count. Start at 25 rows per page with Previous, Next and a range. Keep focus in pagination after a page change.
- Reserve five skeleton rows on initial load. Use one spanning cell for a failure, empty collection or zero matches. For updates prepend a “Show new rows” control instead of shifting the row being read. On narrow layouts move secondary fields to a named row disclosure. If a matrix needs both axes, give just that region horizontal scrolling.
- In moderation, hold the selected case steady as reports arrive. Render evidence as escaped text. Require a confirmed claim and available evidence before enabling decisions. On loss of ownership, preserve notes and explain the read-only state. Review the target, scope, reason, duration and evidence references before submission. After acknowledgment show a receipt and focus the next unresolved case.

### Cards

Use a `--surface` section with 1px `--border`, `--radius-panel` (12), 20px padding or 16 compact, and no resting shadow. Put a **subhead** and optional action in a flex header, content 16 below and an optional footer another 16 below. Space neighboring cards by the grid gap. A static card has no hover response. For one destination, use a heading link with a stretched hit area, `--edge` border, raised hover and selected press. Keep secondary controls outside that hit area. If several actions compete, use ordinary individual controls.

Replace only the card body during local loading, retry or first use. Show stale status by the heading. Keep any actions that still work available. Never put a focusable control inside another one.

### Stat tiles and charts

Use compact cards. Stack a **label** metric name, **metric** value and **caption** comparison with 8px gaps. Align a unit in **body** on the value baseline. Give comparisons a direction, signed change and named interval. Reserve at least 120px height. If space allows, put a 96 × 32 sparkline beside the value. Omit it before truncating a value. Show “Unavailable” and the last confirmed time for a missing reading. Use the card interaction rules only for tiles with a destination.

Give a full chart a labeled period, unit, time zone and View data action. Plot on `--surface` at least 180 high. Use 1px dashed `--border` guides, muted **caption** ticks, `--series-1` through `--series-6` for marks and `--chart-stroke` (2.5) or `--chart-spark` (1.75) for line widths. Distinguish series by marker and dash as well as color. Break lines across missing samples. Keep plot labels outside the fill. Show a raised, edge-bordered readout on hover or focus. Left/Right move between samples, Home/End reach the bounds, Escape dismisses the readout. Preserve the inspected timestamp during updates. Provide the same values in a table.

### Badges and status pills

Use **caption** at 20px minimum height with 6px inline padding and `--radius-sm` (4) for a category badge. Use `--raised` with `--text` for neutral categories. Pair a named rarity with its `--rarity-*` swatch on a neutral background. A status pill has 24px minimum height, 8px inline padding, a 6px gap, a 12px glyph and `--radius-pill` (999). Include a readable state name.

| Meaning | Foreground | Fill | Distinguishing mark |
| --- | --- | --- | --- |
| Healthy, saved | `--success` | `--success-soft` | Check |
| Degraded, stale | `--warning` | `--warning-soft` | Triangle |
| Failed, blocked | `--danger` | `--danger-soft` | Cross |
| Starting, syncing | `--info` | `--info-soft` | Clock |
| Offline, unknown | `--muted` | `--raised` | Hollow circle |

Keep passive labels out of the tab order. An interactive filter uses the full toggle button geometry with `aria-pressed`. Announce a meaningful state change once through its owning region. Avoid animating a permanent live indicator.

## Overlays and feedback

### Modals

Use a labeled native dialog opened modally. Center a `--surface` panel up to 480 wide for confirmation or 640 for a form. Allow 16px viewport margins, a maximum height of `calc(100dvh - 32px)`, 24px padding, a 1px edge, `--radius-dialog` (16), `--shadow-dialog` and a `--scrim` backdrop. Arrange **heading** and Close, a scrolling body, then a right-aligned Cancel and explicit action with 8px gap. Separate sections by 20. Stack actions when they cease to fit.

Focus the first field for a form, Cancel for destructive review, or the heading for long explanatory content. Keep Tab inside. Escape and Close share a dismissal path. Confirm unsaved changes with Save, Discard and Cancel. Ignore backdrop clicks for destructive reviews. While a request runs, identify what remains pending and prevent a second submit. If dismissal is allowed, surface completion in the originating view. Keep the dialog open on validation failure. Restore focus to the invoker on cancellation or the changed record on success.

### Drawers

Anchor navigation to the start edge and inspectors to the end. Use 288 for navigation, `--layout-inspector` (320) for properties and `--layout-copilot` (384) for Copilot. Cap width at the viewport. Give the panel `--surface`, a 1px inner edge, a 60px **subhead** header with Close, a scrolling body with 16px padding and a pinned 60px action footer when needed.

Docked panels are named complementary landmarks in layout flow. Leave the main view interactive. A floating drawer follows modal focus, scrim and shadow rules and fades in while moving up to 16px from its anchored edge over 240ms. At small widths use the whole screen for editing. Preserve selection, draft, scroll and invoking element when switching modes. Keep focus in the panel during that switch if it already owned focus.

### Toasts

Stack up to three at the bottom end, 16px from the viewport edges with 8px gaps. Use a width of `min(360px, 100vw - 32px)`, 12px padding, a 1px edge, panel radius, `--surface` and menu shadow. Put a status glyph next to a **label** summary, optional **body** detail and a named dismiss button. Use status colors on the glyph only. Keep the stack clear of focused controls and the on-screen keyboard.

Queue and deduplicate matching messages. Use a polite status region for routine feedback and an alert for an immediate failure that needs attention. Never take focus on arrival. Auto-dismiss informational copies after 6 seconds only when the result is also visible elsewhere. Pause on focus, hover or hidden page. Keep errors and actions until explicitly dismissed or resolved. Return keyboard focus to the prior control when a focused toast closes.

### Empty states

In the region that would hold content, center a 24px muted icon, **subhead**, one line of guidance and a permitted action. Use a 12px gap, 32px block padding and a 400px text measure. For a small table, left-align the same stack with 16px padding. Use the existing surface and heading level. Give focus only to actions. Distinguish first use (Create or Import), no matches (Clear filters), unavailable data (Retry) and missing access (explain the required capability). Reuse an existing page action when it is already visible.

## Code and operations

Give each pane a named region, a `--layout-toolbar` (44) header on `--surface`, a 1px divider and a scrolling `--canvas` body at least 200 high. Use **code** at 13/20, a 12px inset and a visible focus outline. Keep Wrap, Find and Copy available as labeled controls. Coalesce streaming updates into batches, preserve selection and cancel subscriptions when the scope changes or the pane unmounts.

### Code pane

Order the file or field name, language, unsaved marker and actions above the editor. Use a 48px muted line-number gutter, 12px gutter gap, two-space tab display and horizontal scrolling with wrapping off by default. Keep the active line `--raised` and the selected range `--selected` with `--accent` text. Use `--accent` for keywords, `--success` for strings, `--info` for numbers and `--muted` for comments. Indicate errors with a danger underline and a line-and-column diagnostic in a 36px footer.

Use selectable preformatted text for read-only mode. For editing, expose a labeled multiline text control, hide any duplicate highlight layer and exclude line numbers from copying. Tab moves focus out. Provide Indent and Outdent commands on the toolbar. Ctrl/Command + S saves the draft. Activate a diagnostic to focus and select its range. Preserve the buffer through parse or save failures. Show an empty file as an editable first line.

### Console pane

Show the network, group, instance, environment and connection state above command history. Keep a labeled 44px prompt and Run action pinned below the output. Use **code** for commands, `--accent` for the prompt glyph and **caption** timestamps. Distinguish submitted, running, completed and failed with words and matching status glyphs. Show “No commands run” in a new session.

Enter sends a single allowed command. Up/Down in the prompt recall redacted entries within this target and session. Escape restores the unfinished input. Treat pasted lines as text and require explicit review before any multi-command submission. Route disruptive operations through the same review as the corresponding UI action. If the target changes, disconnects or disappears, disable Run, clear recall and keep any draft bound to its original target. Never replay a command after reconnect without checking its outcome. Users with read-only access see output and a permissions explanation.

### Live log viewer

Place level, source, time range and search before Pause, Follow and Export. Allow the toolbar to wrap. Use one **code** line per record at 20px pitch, with 96px timestamp, 72px level, 144px source and a flexible message. Use muted timestamps and text messages. Pair written levels with info, warning or danger color. Search matches use selected fill and an underline. Below 768, move source and timestamp above the wrapping message. Keep row actions in a separate full-height control or details pane.

- Start following the newest record. Pause following on upward scroll, text selection or Pause. Keep the anchor record stable, count incoming records and offer “Jump to latest”. Resume only on explicit request. Show a gap marker with time bounds when the stream loses data.
- For high volume, keep a rolling 5,000-record window, batch visible updates every 100ms and offer paged history. Preserve anchored records during review or freeze a snapshot with a newer-record count. Provide a paginated, selectable text view as an alternative to virtualized rows.
- Keep the stream out of live announcements. Announce connection changes and a summarized pending count on request. Provide keyboard scrolling, Find next, Find previous and a named details action for the focused result. Show separate waiting, no matches and reconnecting states.
- Redact protected values before rendering, searching, copying or exporting. Render incoming markup and terminal escape sequences as inert text or a fixed allowlist of styled spans. Check export permission separately and show the exact scope and time range before download.

## Creative tools

Use a 224px asset tree, a fluid stage with a 400px preferred minimum and a 320px properties inspector, separated by 16px gaps. Below 976px of usable width, open Assets on demand. Below 736 switch between the stage and Properties. Use one selected entity ID across tree, canvas, inspector and timeline. Keep keyboard focus in the surface that initiated selection. Reflect selection elsewhere without pulling focus.

Use a 44px toolbar with 8px gaps, small buttons, a named mode group and an overflow menu. Arrow keys move among toolbar controls, Enter or Space activates, and toggles expose `aria-pressed`. Put controls on opaque neutral surfaces. Give each drag a click or tap alternative and a keyboard path. Capture the pointer during drag, commit one undoable edit on release and revert on Escape or pointer cancellation. Disable write controls in review mode while retaining inspection, navigation and copying.

### 3D viewport chrome

Place the mode toolbar above a bordered `--canvas` stage and a 36px status strip below. Put named viewpoints, Fit and step zoom in a `--surface` tray inset 12 from the lower edge with a 1px edge and control radius. Keep it outside important imagery when space is limited. Give the stage a name and a text alternative describing the current asset or region. Use a simple centered placeholder with progress until ready.

- Default to Orbit. Drag empty space to rotate, Shift-drag to pan and use the wheel to zoom only while the stage owns focus. Provide step controls for the same operations. With stage focus, arrows pan one grid step, Shift + arrows rotate 15°, plus/minus zoom one step and Home fits the selection. Escape cancels the active tool before clearing selection.
- In Inspect, show the hovered name on an opaque raised tooltip. Select by click or through the object or region list. Outline the selection with alternating light and dark edges and repeat its name and selected mark in the inspector. Use labeled X, Y and Z handles with distinct shapes. Suspend camera movement while manipulating a handle.
- For Move, Rotate and Scale expose Local/World and a visible Snap toggle. Default to steps of 1/16 block, 15° and 0.05 respectively, following `o7studios/cosmetics-3d/src/editor/gizmo.ts:27–38`. Accept exact numeric values in the inspector. Show units, coordinate space and validation there. An invalid edit leaves the previous transform visible and the draft editable.
- Treat preview failure as local to the stage. Keep the object list, properties, missing-resource details and Retry available. Do not rely on the rendered scene to communicate a release check.

### Node-graph editor

Put Add node, Connect, Undo, Redo, Fit and zoom above a scrollable `--canvas` plane. Use a decorative 16px dot grid in `--border` and 8px movement increments. Nodes start at 208 wide with panel radius, `--surface` fill, an edge, 36px **label** header, 12px body inset and 32px port rows. Put incoming ports on the start side and outgoing ports on the end. Use 10px visible ports centered in full target areas. Label each by name, direction and data type.

Use 2px `--edge` connections with arrowheads. Highlight a hovered node with raised fill. Selection uses a 2px accent outline, a selected header and a check. A provisional link is dashed. Mark compatible destinations with a plus and incompatible ones with a reason. Show invalid links as danger dashes with a written diagnostic. Reject an incompatible drop without removing the existing connection.

Offer a synchronized list of nodes, ports and connections. Select a source, choose Connect, then choose a compatible destination by click or keyboard. Escape cancels. With a node move handle focused, arrows move 8px, Shift + arrows move 32px. Expose numeric X/Y controls and a named Disconnect action. Confirm removal of a node with dependent links. After deletion focus the next node in list order. An empty graph offers Add node. A load failure preserves the last good graph as read-only.

### Animation timeline

Reserve `--layout-timeline` (240) beneath the editor. Use a 44px transport bar, 32px ruler, 160px sticky track labels and scrolling 32px tracks. Keep the clip selector, Play/Pause, Loop, time input, total duration, Insert keyframe and zoom accessible. Keep ruler and tracks on the same horizontal scale. Start at 100px per second with major ticks each second. On zoom, double or halve the interval to keep major ticks 64–128px apart.

Use `--surface` labels and `--canvas` tracks. Draw 10px diamond keys with an edge. On hover use raised backing. For a selected key use an accent fill, a second outline and a selected track label. Use a 2px accent playhead with a triangular handle and a numeric time readout. Group crowded keys under a count that opens a list so their hit areas never overlap.

Space toggles playback when the transport or ruler owns focus. Left/Right step one frame at the clip's frame rate, Shift moves ten frames, Home/End reach the bounds. Play from the current position. Stop at the end unless Loop is enabled. Never autoplay on selection. Expose the ruler as a slider with elapsed and total time. Suppress per-frame live announcements.

Pause before editing. Drag a key, enter its time or choose it from the track list and use Move earlier/later. Snap to the clip frame interval and constrain edits to the clip duration. Ask before replacing a colliding key. Preserve missing-bone tracks with a visible error and Remap. With no clips offer Create clip. Below 768px or when less than 320px of stage height would remain, open the timeline as its own pane.

## Chat panel

Use a 60px header with ticket title, state, assignment and Close. Keep a scrolling transcript between it and the pinned composer. For support, allocate a 320px inbox, at least 384px conversation and 320px context pane with 16px gaps. Collapse context below 1056px of available width and switch to one pane below 720px. Preserve scroll by ticket and keep the composer above the on-screen keyboard.

- Group messages by sender and delivery mode. Show role and time in **caption**, body text in **body**, 8px between messages and 16px between groups. Use 12px padding and panel radius, up to 80% of the transcript width. Incoming messages use `--surface`, outgoing messages use `--selected`, and internal notes use `--raised` with a lock and “Internal note”. Keep all content readable as plain text. Show raw chat colors as swatches with names alongside the accessible transcript.
- Use a labeled mode selector, multiline input growing from two to six lines and a 44px Send button. Enter inserts a line break. Ctrl/Command + Enter invokes the labeled action. For Internal note, change the input label and action to Save note. Key drafts by ticket and mode. Never carry a note into the reply field. Disable submission for blank content, missing permission or an unavailable connection.
- Open a support ticket at its heading. Keep the composer focused after send. Show pending, delivered and failed labels. Retry with the same message identifier to prevent duplicates. Preserve drafts on error and confirm resolution when drafts remain. For an empty thread show a short invitation to start the conversation. Announce new messages politely by role while following. When reading earlier messages, keep the visible anchor and offer a counted Jump to latest.
- For Copilot use `--layout-copilot` (384) docked only when 960px of main content remains. Otherwise use a modal drawer. Replace assignment with visible scope and focus the composer on open. Show Stop while generating, label interrupted replies and announce completion once. Show supporting records as links and proposed changes as a before/after comparison. Route Review change through the same authorization and confirmation as a manual edit. Invalidate proposals when the scope, permissions or source revision changes.
