# Studio screen patterns

Use these as implementation layouts for Atoll Studio. Driftwood, its activity and all records below are fictional fixtures. Brackets indicate controls, `>` marks the selection and `v` opens a list. A box represents a region, so a line in a wireframe does not require a visible border. The first example includes the shell. Subsequent examples show the workspace only, except for setup.

The [visual foundations](README.md) and [component specifications](components.md) govern every screen. Read dimensions from [raphael-goetz/atoll/design/tokens.json](../../design/tokens.json). These are proposed Atoll workflows. The wrapping header takes its cue from `o7studios/shop-admin/components/page-header.tsx` and the time-series crosshair from `hoprift/components/src/charts/charts.css`. See the [reference notes](o7-reference.md) for the visual research.

## Shared layout and behavior

| Viewport in CSS px | Navigation | Workspace grid | Outer padding |
| --- | --- | --- | --- |
| 1200 and up | 224 px sidebar | 12 equal columns, 16 px gap | 32 px |
| 768–1199 | 64 px rail | 8 equal columns, 16 px gap | 24 px |
| Below 768 | Menu in a drawer | 4 equal columns, 12 px gap | 16 px |

- Place the 60 px top bar over the workspace. Center ordinary page content at a maximum of 1600 px. Editors, maps and conversations fill the available space. Use `minmax(0, 1fr)` for tracks that hold variable text. Give long labels a second line before truncating them.
- Use one page heading. Align actions to its right with an 8 px gap and wrap them below it when space runs out. Separate sections by 24 px. Keep a single primary action per task. Status always includes words. Pair the selection fill with a leading mark and a programmatic current or selected state.
- Make the network, selected entity, tab and non-sensitive filters addressable through the Dioxus router. Key draft state by network and entity. Cancel stale loads when the target changes. Browser Back must restore scroll, filters and the control that opened a detail view. Never put message text or draft values in the URL.
- On a route change, focus the heading with `tabindex="-1"`. On local changes, retain the active control. When an editor closes, return focus to the invoking row or, if removed, its successor. Preserve logical DOM order when panes stack. Inactive panes leave the tab order.
- Use placeholders matching the final geometry for the first load. Mark only the loading region busy. Keep the last confirmed values and timestamp during refresh. Distinguish no data, no matches and failure with a direct next step. Disable dependent actions while their prerequisites are unavailable. Explain the reason beside the action.
- With a docked panel, use the **remaining** main width to decide when to fold panes. Do not shrink the content below its minimums. Keep scroll inside named tables, diagrams and timelines. At 320 px, the page itself must fit without horizontal scrolling.

## 1. Network overview

Use this screen to spot a capacity or performance change and open the affected group.

```text
+--------------------------------------------------------------------------+
| Atoll Studio  | [Driftwood v]     Network             [Search] [Copilot] |
+---------------+----------------------------------------------------------+
| > Overview    | Network overview        [Last 24 hours v] [+ Add server] |
|   Servers     |                                                          |
|   Players     | Players online    | Running servers    | Tick rate       |
|               | 1,284             | 12 / 12            | 19.9 TPS        |
|   Content     +----------------------------------------------------------+
|   CMS         | Player activity                         [View data]      |
|   Maps        |                       /\          /\  _      /           |
|               |   ____/\_____   _____/  \________/  \/ \____/            |
|   Moderation  |              \_/                                         |
|   Support     +----------------------------------------------------------+
|               | Server groups                                            |
|               | Group                   Servers     Players      [Sort]  |
|               | Lobby                     3 / 3         184          [>] |
|               | Survival                  5 / 5         628          [>] |
|               | Minigames                 4 / 4         472          [>] |
+--------------------------------------------------------------------------+
```

**Composition.** Give each tile four columns. Place the activity chart and server groups table on separate full-width rows. Make the group name a link. The range picker defaults to Last 24 hours and changes the chart and tile comparisons. Current values and running versus desired counts stay live. Label the chart time zone and make its data available in an equivalent table.

**Interaction.** A keyboard user can focus the plot, step through samples with arrow keys and dismiss the readout with Escape. Keep the same point selected as samples arrive. Add server opens a scoped setup flow with Driftwood preselected. After creation, focus the new server link.

**Fallbacks.** Draw a gap for missing samples. Never infer zero players from a failed request. With no groups, replace the metrics area with a short explanation and use the existing Add server action. At eight columns use a 4/4 row followed by an 8-column tick tile. On phones stack the tiles and show group, health and expandable counts.

## 2. Server group detail

```text
+--------------------------------------------------------------------------+
| Servers / Survival                 [Healthy]       [Edit capacity]       |
| > Instances      Metrics      Console      Settings                      |
+--------------------------------------------------------------------------+
| Instances (5)                       [Filter]   | Capacity                |
| Name        Status       Players    TPS        | 5 running / 5 desired   |
| > survival-1  Healthy        128   20.0        | Min 3      Max 8        |
|   survival-2  Healthy        136   19.9        | [View scaling rules]    |
| [Show 3 more]                                  +-------------------------+
|                                                | Recent changes          |
|                                                | Replica added   12m ago |
+--------------------------------------------------------------------------+
| Selected instance     survival-1                    [View logs] [More v] |
+--------------------------------------------------------------------------+
```

**Composition.** Use eight columns for instances and four for capacity and changes. The selected instance owns the action strip beneath the table. Metrics, Console and Settings replace the instance area in place. Keep the current group, target instance and environment visible above a command field.

**Interaction.** Select an instance with a labeled radio control. View logs opens Console scoped to that instance. Edit capacity opens a form showing current, minimum, desired and maximum counts. Require minimum ≤ desired ≤ maximum. Before reducing capacity, show affected instances, connected players and the drain plan. Submit once and keep the pending count distinct from the running count.

**Fallbacks.** A group at zero desired instances shows “Scaled to zero” and Edit capacity. If an instance vanishes, clear its selection, disable commands and announce the change. On the rail layout, put a compact capacity summary above a full-width table and collapse changes. On phones use expandable instance rows and move actions inside the selected row.

## 3. Player profile

```text
+--------------------------------------------------------------------------+
| Players / Player 042                                  [Open support]     |
+--------------------------------------------------------------------------+
| [Avatar]  Player 042   | > Activity    Sessions    Moderation    Notes   |
| Online                 +-------------------------------------------------+
| Survival               | [All groups v]     [Last 7 days v]              |
|                        | Now       Connected to Survival                 |
| Session   23 min       | 23m ago   Left Lobby                            |
| [View server]          | 24m ago   Joined Driftwood                      |
|                        | [Load earlier activity]                         |
+--------------------------------------------------------------------------+
```

**Composition.** Give the identity summary four columns and the selected tab eight. Always show a readable player label alongside the avatar. Group events by day, newest first. Show an absolute time and zone on focus or hover over a relative timestamp.

**Interaction.** View server opens the current group. Open support carries only the player reference into the new ticket. Put sensitive actions in Moderation with an explicit reason and review step. Render restricted tabs only for authorized viewers and handle direct navigation to a restricted tab with a permission message.

**Fallbacks.** When offline, replace the active session and link with last seen or “No recorded sessions.” If a timeline page fails, retry that page inside the list. Preserve the reading position when newer events arrive. At eight columns use 3/5. On phones put a compact summary above the tabs, wrap the filters and keep event details in a single column.

## 4. Content editor

Keep a 224 px asset tree, fluid preview of at least 400 px and 320 px inspector, with 16 px gaps. Use a 44 px toolbar above the preview. At less than 976 px of usable width, open the tree from an Assets button. Below 736 px, switch between Preview and Properties, retaining selection, camera and draft. On phones the preview fits the available width. Never require manipulation of a 3D object to edit a property.

Save records a draft. Build pack validates a saved revision, then shows progress, an artifact summary and a separate release action. A failed build leaves the last successful artifact available. Link each error to its field or asset. If there are no assets, show Create and Import in the tree. Before replacing unsaved work, offer Save, Discard and Cancel.

### Item

```text
+--------------------------------------------------------------------------+
| Content / Items / Tide key             Draft       [Save] [Build pack]   |
+--------------------------------------------------------------------------+
| [Find asset]    | [Inventory v]  [Reset view]   | Properties             |
| > Tide key      |                               | Name  [Tide key]       |
|   Reef lamp     |           +------+            | Base  [Stick v]        |
|   Shell         |           | Icon |            | Model [tide_key]       |
|                 |           +------+            | Tier  [Rare v]         |
| [Import]        |                               | Lore  [Add line]       |
|                 | [1x] [2x] [4x]                | [Edit behavior]        |
+--------------------------------------------------------------------------+
| Validation   No issues                                 [View history]    |
+--------------------------------------------------------------------------+
```

**Composition.** Show the inventory-scale preview first. Offer a held view and integral zoom steps. Bind name, base item, model, rarity and lore to the selected item. Keep the rarity name visible next to its swatch. Give the preview a text equivalent assembled from the name, tier and lore.

**Interaction.** A property edit updates the draft preview and validation summary. Selecting a missing model focuses the model picker. Keep a labeled placeholder for a missing asset. Edit behavior replaces the preview with the node graph and exposes the same node connections in a list. Returning to the preview restores the previous zoom.

### Mob

```text
+--------------------------------------------------------------------------+
| Content / Mobs / Reef ray              Draft       [Save] [Build pack]   |
+--------------------------------------------------------------------------+
| Model tree      | [Orbit] [Move] [Rotate]       | Right fin              |
| - Body          |          ___    ___           | Position  [X] [Y] [Z]  |
|   Left fin      |         /   \__/   \          | Rotation  [X] [Y] [Z]  |
| > Right fin     |         \___/  \___/          | Scale     [X] [Y] [Z]  |
|   Tail          | [Front] [Side] [Fit]          | [Insert keyframe]      |
+--------------------------------------------------------------------------+
| [Glide v]  [Play] [Loop]       0.6 s / 2.0 s                 [Zoom +]    |
| Right fin             o---------|--o------------------o                  |
| Tail                  o---------|---------o-----------o                  |
+--------------------------------------------------------------------------+
```

**Composition.** Select the same bone in the tree, viewport, inspector and timeline. Reserve 240 px beneath all three panes for the timeline. Align the playhead with the ruler. Keep the clip name, elapsed and total time visible during playback.

**Interaction.** Play starts from the playhead. Pause before editing a transform. Insert keyframe writes the current transform at the selected time. Offer numeric time entry and a keyframe list alongside dragging. If a clip references a missing bone, point to the affected tracks and offer remapping. With no clips, offer Create clip and leave the model editable. Below 768 px or when the stage would be less than 320 px tall, open Timeline as a separate pane and restore focus to its toggle on return.

## 5. CMS entry editor

```text
+--------------------------------------------------------------------------+
| CMS / Lobby welcome              Draft 8     [Compare] [Review release]  |
+--------------------------------------------------------------------------+
| > Edit     Preview     History                | Release details          |
| Title   [Welcome to Driftwood]                | Target    [Lobby v]      |
| [Bold] [Link] [Insert block]                  | Language  [English v]    |
+-----------------------------------------------+ Live      Version 7      |
| Start your journey at the pier.               | Draft     Version 8      |
| [Choose a game]                               +--------------------------+
| [+ Add block]                                 | Checks    1 issue        |
|                                               | [Find missing link]      |
+--------------------------------------------------------------------------+
| Saved just now                                           [View changes]  |
+--------------------------------------------------------------------------+
```

**Composition.** Use eight columns for the document and four for target, language, revision and checks. Keep the formatting bar within the editing pane. Show the draft state in the header and last confirmed save in the footer. Preview uses the selected language and target.

**Interaction.** Start new entries with a focused title and Add block. Autosave after 800 ms of idle editing. Show Saving, Saved or Save failed with Retry. Compare opens the draft against the live version. Review release lists target, language, changed blocks and validation issues. Confirm publication in that review only after blocking issues are resolved.

**Fallbacks.** If the live revision changes, preserve both copies. Offer a side-by-side comparison and a new draft based on the resolved changes. Never overwrite the newer copy silently. At eight columns fold release details into a summary above the document. On phones compare revisions with a labeled version switch, preserve scroll per revision and put checks before the final action.

## 6. Map browser

```text
+--------------------------------------------------------------------------+
| Maps / Tidal basin            [Revision 6 v]           [Review release]  |
+--------------------------------------------------------------------------+
| [Search maps]    | [Orbit] [Inspect] [Layers]      | Selection           |
| > Tidal basin    |           /\       /\           | Spawn plaza         |
|   West reef      |        __/  \_____/  \__        | [Go to spawn]       |
|   Beacon         |        ~~~~~~~~+~~~~~~~~        | [Add marker]        |
|                  |        ~~~~~~~~~~~~~~~~~        +---------------------+
| [Import map]     | [Top] [Fit map]  [-] [+]        | Checks   Passed     |
+--------------------------------------------------------------------------+
| [List regions]          Chunks loaded   48 / 48         [Compare with 5] |
+--------------------------------------------------------------------------+
```

**Composition.** Reuse the editor widths and collapse rules, with a map library on the left and selection details on the right. Keep the camera controls on opaque surfaces within the viewport. The bottom strip shows loading progress, the region list and a comparison action.

**Interaction.** Open a revision at its saved spawn. Orbit changes the view. Inspect selects a region by pointer or through List regions. Both paths show the same selection and actions. Offer named viewpoints, keyboard pan, step zoom and Fit map. Preserve the camera when comparing revisions of the same map. Review release shows the exact source revision, target groups, checks and rollback revision before deployment.

**Fallbacks.** Mark unavailable regions, show the failed count and allow a targeted retry. If rendering is unavailable, keep the region list, markers and release checks usable. An empty library offers Import map. On phones dedicate the main pane to Map or Regions and open the selected region in a separate details view.

## 7. Moderation queue

```text
+--------------------------------------------------------------------------+
| Moderation queue     [Open v] [All groups v] [Oldest first v]     [Mine] |
+--------------------------------------------------------------------------+
| 6 open             [2 new]    | Case 18                  [Claim case]    |
| > 18   Spam            14m    | Lobby   /   Player 042                   |
|   19   Harassment      11m    +------------------------------------------+
|   20   Spam             8m    | > Evidence    History    Internal notes  |
|   21   Spam             7m    | Flagged message    [Show context]        |
|   22   Griefing         4m    | ... surrounding messages ...             |
|   23   Spam             1m    | [Open player profile]                    |
|                               +------------------------------------------+
|                               | [Dismiss] [Escalate] [Review action]     |
+--------------------------------------------------------------------------+
```

**Composition.** Allocate five columns to the filtered queue and seven to case details. Keep each row to case number, reason, age and ownership. Put the case number and target above the evidence and keep the decision controls below it. Distinguish reported text from staff notes with labels.

**Interaction.** A new report increments the pending count. Activating that count merges rows without moving the selected case. Claim case must succeed before a decision. Review action presents the target, scope, duration, reason and evidence references. Use a final action verb such as “Mute for 10 minutes.” On completion, show a receipt and move focus to the next unresolved case.

**Fallbacks.** If another moderator claims the case, preserve draft notes and switch to read-only detail. Failed evidence shows Retry and blocks decisions that depend on it. Distinguish “Queue clear” from “No reports match” with Clear filters for the latter. At eight columns use 3/5. On phones drill into the case and return to the same queue position.

## 8. Live support chat

```text
+--------------------------------------------------------------------------+
| Support      [My open chats v]                          [Start chat]     |
+--------------------------------------------------------------------------+
| [Search]        | Ticket 12             [Resolve]  | Context             |
| > 12   Open     +----------------------------------+ Player 042          |
|   13   New      | Player               15 min ago  | Survival            |
|   14   Open     | Where is my pack?                | [View profile]      |
|                 | Support               2 min ago  +---------------------+
|                 | Try joining the lobby again.     | [Assign]            |
|                 +----------------------------------+ [Transfer]          |
|                 | > Reply      Internal note       | [Create case]       |
|                 | [Write a reply...]      [Send]   |                     |
+--------------------------------------------------------------------------+
```

**Composition.** Use a 320 px inbox, flexible conversation of at least 384 px and 320 px context panel, with 16 px gaps. Keep the ticket title and composer in view while the transcript scrolls. Display sender role and time for each message group.

**Interaction.** Opening a ticket focuses its heading. Keep separate drafts for each ticket and delivery mode. Switching to Internal note replaces the field label and changes Send to Save note. Drafts never cross modes. When reading older messages, show a Jump to latest control with an unread count. Preserve the top visible message as history loads. Resolve shows outstanding drafts and a confirmation.

**Fallbacks.** Failed messages stay in the thread with Retry and a delivery label. Keep drafts when reconnecting and prevent duplicate sends. For an empty inbox offer Start chat. Below 1056 px of available width, move context behind a Details button. Below 720 px, use separate inbox and conversation views. Keep the active composer above the on-screen keyboard.

## 9. AI copilot panel

```text
+--------------------------------------------------------------------------+
| Network / Survival                       | Copilot                 [X]   |
+------------------------------------------+-------------------------------+
| 5 running / 5 desired                    | Scope   Survival    [Change]  |
|                                          | You                           |
| Instance       Players      State        | Add one replica.              |
| survival-1         128      Healthy      |                               |
| survival-2         136      Healthy      | Proposed change               |
| ...                                      | Desired replicas   5 -> 6     |
|                                          | [View capacity]               |
|                                          | [Discard] [Review change]     |
|                                          +-------------------------------+
|                                          | [Ask about this group] [Send] |
+--------------------------------------------------------------------------+
```

**Composition.** Dock a 384 px panel against the workspace end when at least 960 px of main content remains. Otherwise use a modal drawer, full width on phones. Keep the title, close button and scope visible above the scrolling transcript and pin the composer below. Never cover the action being reviewed.

**Interaction.** Open from the top bar and focus the composer. For an empty thread suggest a scoped question such as “Which group has the fewest free slots?” Show the records used for each answer as links back to Studio. During generation expose Stop. Announce completion once. For a proposed change, show current and proposed values, target and likely impact. Review change opens the same permission and confirmation flow as a manual edit.

**Fallbacks.** If the target, permissions or revision change, invalidate the proposal and offer Refresh. If a tool fails, identify the unsuccessful step and preserve the prompt. Label an interrupted draft as incomplete. Closing the panel restores the trigger. Keep the underlying selection and scroll position intact.

## 10. Onboarding

```text
+--------------------------------------------------------------------------+
| Atoll Studio                                           [Save and exit]   |
+--------------------------------------------------------------------------+
| Setup                | Create a network                                  |
| > 1  Network         | Step 1 of 3                                       |
|   2  Server          |                                                   |
|   3  Review          | Network name                                      |
|                      | [Driftwood                                   ]    |
|                      | Host                                              |
|                      | (*) This machine   ( ) Existing node              |
|                      +---------------------------------------------------+
|                      |                             [Continue]            |
+--------------------------------------------------------------------------+
```

**Composition.** Replace the application shell with a centered setup panel up to 800 px wide. Reserve 200 px for an ordered progress list. Keep the current step, its fields and navigation together. Use a visible label and inline validation for each field.

1. **Network.** Focus the name field. Default to This machine. Show the existing-node picker only after that option is selected.
2. **Server.** Select an initial distro, set a group name and review its resource requirements. Offer a lobby as the starting choice. Back keeps the previous answers.
3. **Review.** Summarize the host, network, group and resource checks. Link each row back to its step. Create network starts once, shows per-step progress and finishes with Open overview focused.

**Fallbacks.** A failed check links to the field that can fix it. After partial creation, identify completed steps and retry only the failed step. Save and exit stores the draft and returns to a start screen with Resume setup. Below 768 px replace the side list with “Step 1 of 3” and the current step title. Stack the navigation controls when their labels would wrap.
