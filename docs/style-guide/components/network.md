# Network operations

Use the network gallery to compare player routes, instance health and resource pressure. Run `cargo xtask ui-gallery` and open `target/ui-gallery/dark.html#network`. Switch to the light preview or a phone width from `target/ui-gallery/index.html`. The gallery contains fictional snapshots. Use a mounted Studio view to test callbacks and keyboard input.

Keep the active network, environment and connection visible in the [shell](navigation.md). Supply authorized snapshots from the owner. None of these components opens a network connection or executes an operation. Use stable IDs across refreshes and remount a view when the network or environment changes.

## TopologyGraph

Pass a document-unique `id`, a descriptive `title`, the measurement `period`, a list of `TopologyNode` records and directed `PlayerFlow` records. Node IDs must be unique and nonempty. Use distinct display names for replicas. Count transfers across each directed pair once for the same period. A player can traverse several edges, so summing the edges overcounts unique players.

The diagram flows from top to bottom. Proxies lead to lobbies and queues, then to games, development servers and build servers. Additional hops create more layers. Stable role and ID order keeps nodes in place when readings change. Each square card has a role tag, name and health pill. Solid arrowheads show direction. Positive counts have moving dashes, while zero counts keep a dotted line. **Pause motion** stops the dashes. Reduced motion keeps all routes static.

| Interaction | Result |
|---|---|
| Tab into the diagram | Focus the current node. The diagram has one node tab stop. |
| Up or Down | Follow the closest incoming or outgoing connection. |
| Left or Right | Move one node in reading order, including disconnected replicas. |
| Home or End | Move to the first or last node. |
| Enter, Space or click | Select the focused node and emit its ID through `on_select`. A check and `aria-pressed` mark the selection. |
| Drag the background or use the four pan buttons | Move within the graph bounds. The pan buttons become available when the diagram extends beyond the viewport. |
| Alt + wheel or the zoom buttons | Change magnification in 25% steps from 75% to 200%. **Reset view** restores the starting frame. |
| **View data** | Inspect source, role, health, destination and player count in a keyboard-scrollable table. Selecting a source updates the diagram too. |

Use `initial_selected` for the first selection and `disabled_reason` to explain why selection is unavailable. The table starts open unless `show_data` is false. A cyclic graph, an unknown endpoint, duplicate routes or invalid IDs yield an error and open the table. Below 42rem of panel width, a stacked list replaces both the diagram and table. Each entry wraps the full instance name, keeps the same selection control and lists all destinations and counts. Terminal and isolated instances remain visible even without transfers.

## InstanceCard, InstanceGrid and RegionBadge

Give each `InstanceCard` a unique DOM ID and an `InstanceSnapshot`. A snapshot carries a stable HTML-safe ID, name, role, region, health, player count, TPS, memory and CPU percentages, uptime in seconds and allowed menu items. Use `None` for a missing reading, including TPS on a proxy. Percentages outside 0–100 are unavailable. Uptime and estimated waits use up to two adjacent units. A blank region appears as **Unknown region** with a map symbol.

`InstanceGrid` groups by `InstanceGrouping::Role` by default. Choose `Region` for alphabetical regions. The grid preserves input order within each group. Pass `on_group_change` to offer a selector and set `group_by` to the chosen value.

Supply only permitted [menu items](overlays.md). An empty list hides the menu. The accessible name of each Actions button includes its instance name. Use `actions_disabled` to show a reason alongside an unavailable trigger. `on_action` returns the instance and action IDs together. Recheck the target and permissions in the owner and use the shared review dialog before a consequential operation.

## Availability and activity

Supply a time zone and equally spaced, unique time labels. Include the date when hourly readings span midnight. Hover, touch or focus the plot to inspect a value. Arrows step through samples, Home and End reach the limits and Escape dismisses the tooltip. The plot is one keyboard stop and exposes its current label and reading as slider value text. Set `initial_sample` to a zero-based visible index to start with a readout. Use `disabled` to suspend inspection while retaining the sample table.

- **UptimeBar** shows the newest 90 intervals from oldest to newest. Choose `UptimeInterval::Daily` or `Hourly`. Supply a status per interval. Operational, degraded, outage and maintenance have distinct bar heights or positions. Stripes identify a missing sample. A short series has leading gaps.
- **Heatmap** accepts `HeatmapData::ByHour` with 168 hourly counts from Monday midnight to Sunday evening, or `Calendar` with the first weekday (Monday is 0) and dated daily counts. Four equal positive bands run to the highest observed count. The length of a line under each cell repeats the intensity. Outlined cells are zero and striped cells have no sample.

Both views and `Donut` use the [chart sample table](data.md). Set `show_data` to start expanded. The caption and header cells identify the measure and units. The table scrolls within its named region.

## Capacity and admission

Use a stable [series slot](data.md) for each `NetworkSlice` as readings change. Each slice has a distinct label and an unsigned value. Keep units consistent across a stack. The visible legend gives exact values in display order.

| View | Reading and interpretation |
|---|---|
| `Gauge` | CPU and memory use 0–100%, with warning at 75% and critical at 90%. TPS uses 0–20 with warning at 18 and critical at 15. Thresholds are inclusive. Supply `warning` and `critical` to override them. The meter names its value, unit and severity. |
| `Donut` | Game shares run clockwise from the top. The center gives the player total. The legend and data table give counts and percentages. A measured zero total has no defined shares. |
| `QueueMeter` | Give the queue size, optional one-based position and optional estimated wait in seconds. Supply priority lanes in admission order with counts totaling the size, or omit lanes if unknown. The marker locates the position within the queue. |
| `ResourceBar` | Give a positive capacity, a limit between zero and capacity, a unit and a usage breakdown. The vertical line marks the limit. The scale expands if usage exceeds capacity. The warning includes text when usage meets or exceeds the limit. |

## Read states

Wrap a view in `NetworkPanel` with a descriptive title and a `ReadState<()>`. During the first load it announces loading and marks only the placeholders busy. An empty response offers guidance. A failed response displays the safe message and optional `on_retry` action. For a stale snapshot keep the last confirmed children mounted and pass a time with its zone. Disable unavailable actions in those children and pause incoming snapshots in the owner when needed. The diagram's motion control affects only animation.
