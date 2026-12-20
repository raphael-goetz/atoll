# Tables, charts and metrics

Use a tile for a current reading, a chart for change over time and a table for
records people need to compare or act on. Keep the unit, time zone and age of
the data visible. A gap means there was no reading. Only a measured zero is zero.

## Number formatting

Use [`format_number`](../../../crates/atoll-ui/src/data/number.rs) for English
counts and decimals. It preserves integer precision and groups thousands with
commas. Pass `format_args!("{value:.2}")` to keep two decimal places, as in
`1,284.50`. For short axis labels, `compact_number(1_234.5)` produces `1.2k`.
Keep exact grouped values in chart readouts, sample tables and accessible
names. Numeric ARIA attributes, geometry and sort keys use the raw measurement.

## DataTable

Give each instance a unique `id`, a descriptive `title` and a short `primary`
heading. The title also names the native table caption and its scroll region.
The first data column is a row header with a link. Use a stable, HTML-safe
`TableRow.id` and keep `label` meaningful outside the current sort order.

| Choice | Behavior |
| --- | --- |
| `TableCell::Number(raw, text)` | Sort by the raw value. Display text gets automatic grouping for plain numbers and preserves labels such as “3 / 4”. Put the unit in the heading. Set `TableColumn.numeric` to align the heading and values to the end. |
| `TableCell::Unavailable` | Show a missing reading explicitly. |
| `TableColumn.secondary` | Below 768 px of table width, move this field into the row’s **Details** disclosure. **Sort by column** still offers every column. |
| `compact` | Reduce 44 px body rows to 36 px for dense lists. Coarse pointers retain at least 44 px controls. |
| `selection` | Default to `None`. Use `Single` for one radio group or `Multiple` for checkboxes and a page selector with a mixed state. |
| `page_size`, `page`, `on_page_change` | Supply all rows. Pages default to 25 rows and a minimum size of one. Omit `page` for local paging or pass a zero-based index and update it from the callback. Out-of-range indices show the last page. |

Activate a column button to sort, then activate it again to reverse the order.
Only the sorted header carries `aria-sort`. Sorting precedes paging and requests
page zero. On row links, Up and Down move between visible records. Home and End
reach the first and last. Escape closes an open action group and returns focus
to its trigger.

The owner handles `TableIntent` and supplies the next selection through
`TableRow.selected`. **Select all** affects only the visible page. Keep permitted
row actions separate from navigation and selection. Hold incoming records
outside the current list until the owner handles `ShowNewRows`.

Use `ReadState::Loading` for the first fetch. A status message stays outside the
busy table while five placeholder rows reserve space. Sorting is disabled until
the fetch completes. Use `Stale` with a last-confirmed time for an interruption
and `Failed` for an unavailable result. The table offers
**Retry** on failure and **Clear filters** for a filtered empty result. Pass
`empty` to provide a first-use action.

The sticky header uses uppercase pixel labels. Alternating canvas bands and
hairlines separate records. Row selectors use the same native checkboxes and
radio styling as [form controls](controls.md). The hit area is 32px or 44px on
coarse pointers. IDs and quantities use the mono face and tabular figures.
Keep the named scroll region focusable so a wide table can scroll without
widening the page.

## Chart and Sparkline

Use `ChartKind::Line` (the default) for a continuous quantity or
`ChartKind::Bar` for grouped counts. Each bar starts at zero. Positive and
negative values extend in opposite directions. A missing sample leaves its
space in the group. Series appear in legend order at each timestamp.

Supply unique, equally spaced timestamp labels and one value per timestamp.
Use `None` for a gap. Missing and non-finite readings appear as **No sample**.
Assign each series a stable `SeriesSlot` across refreshes and filtering. The
six slots pair `--series-1` through `--series-6` with distinct symbols and line
patterns. Longer lists split into labeled plots of at most six series each.

Hover, touch or focus a plot to inspect a timestamp. Arrow keys move one sample,
Home and End reach the limits and Escape dismisses the readout. The slider
announces the time, time zone, names, values and unit. **View data** opens a
captioned table with the same samples. Use `show_data` to start expanded and
`initial_sample` to start at a particular timestamp. A sparkline exposes its
values in chronological order through an image label.

## StatTile and AnimatedCounter

Pair a short uppercase label with a large display number. Keep the unit on the
value baseline. Give `Reading::Available` a formatted string and a comparison
such as “+8 players over 1 hour”. A signed change gets a direction arrow.
Direction alone says nothing about network health. Optional samples cover the
same interval. The sparkline yields space to the reading on narrow tiles.
For `Reading::Unavailable`, include the last confirmed time and time zone.

`AnimatedCounter` takes a `u64` value. Keep the default comma in Studio.
The optional `separator` still supports other grouping conventions and
`separator: ""` for plain digits. `StatTile` groups plain numbers and accepts
`animate: true` for plain unsigned counts. The tile retains decimal precision
and leaves compound labels such as durations and version strings intact.

The final value is always present for server rendering and assistive
technology. On first intersection, users who allow motion see a 240 ms
count-up. Subsequent updates do not replay it. Charts update directly.

## Review

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. Inspect
dark and light previews at desktop, 390 px and 320 px. Check the forced hover,
focus and pressed states, the mixed selection, the signed bars and the gap in
the sample table. The gallery is static. Verify callbacks, keyboard navigation
and first reveal in a mounted Dioxus view, including reduced motion.

The implementations and component styles live in
[`table.rs`](../../../crates/atoll-ui/src/data/table.rs) and
[`chart.rs`](../../../crates/atoll-ui/src/data/chart.rs). The
[gallery](../../../crates/atoll-ui/src/data/gallery.rs) uses fictional data.
