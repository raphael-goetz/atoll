# Advanced forms

Use these controls from `atoll_ui` alongside [basic fields and actions](controls.md). Give every control a stable, document-unique `id` and a visible `label`. Each uses the shared `Field` wrapper, including its `hint`, `error` and `ControlSize`. Choose Small for dense views, Medium for ordinary forms or Large for touch-first tasks. Keep important instructions in the hint so they remain visible during editing.

## Scheduling

Use civil dates in the schedule's time zone. Pass `today` explicitly to the calendar and both date pickers so the server and browser agree about the day. `CivilDate::new(year, month, day)` and `CivilDate::parse(text)` return `None` for invalid dates. The supported years are 0001 through 9999.

Share a `DateRules` value between the picker and submission checks. Its optional `min` and `max` are inclusive. `disabled_dates` lists individual exceptions. Set `week_start` to any `WeekStart` weekday. Monday is the default.

| Control | Value and callback | Use |
| --- | --- | --- |
| `Calendar` | `Option<CivilDate>` and `on_change(CivilDate)` | Keep one month visible. The current day is underlined, unavailable dates are struck through and the selection has a solid face. |
| `DatePicker` | `String` and `on_edit(String)` | Type `YYYY-MM-DD` or open the calendar. Clear emits an empty draft. Use `rules.validate(&draft)` for a nonempty date. |
| `DateRangePicker` | `Option<DateRange>` and `on_change(Option<DateRange>)` | Pick an anchor, then the other endpoint. The control orders the days, highlights the inclusive interval and shows its dates in text. A range cannot cross a disabled day. Clear emits `None`. |
| `TimeField` | `String` and `on_edit(String)` | Use a 24-hour `HH:MM` value. The minute `step` starts at midnight and defaults to 1. `validate_time(&draft, step)` returns minutes since midnight or a correction. |

Return each edited string to the field, including partial and invalid drafts. Keep the date and time zone with the schedule when saving. The text fields support `required` and `read_only`. For a range supplied by another source, construct it with `DateRange::new(a, b)`, check `rules.allows(range)` and read `range.start()` and `range.end()`.

The calendar follows the [date picker dialog and grid pattern](https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/examples/datepicker-dialog/). Tab enters the days at one stop. A range shows adjacent months when its container has at least 42rem, and the focused month when narrower. The date dialog opens at the selection or today, constrained to the allowed period. It appears beside the trigger where CSS anchor positioning is available. Choosing a day or dismissing the dialog returns focus to the trigger.

| Key | Calendar | Time |
| --- | --- | --- |
| Left or Right | Move one day | Move the text caret |
| Up or Down | Move one week | Advance or retreat one interval |
| Home or End | First or last day of the week | First or last allowed time |
| Page Up or Page Down | Previous or next month | — |
| Shift with Page Up or Page Down | Previous or next year | — |
| Enter or Space | Choose the focused day if available | — |
| Escape | Close the date dialog or discard the unfinished range | — |

## Color

`ColorPicker` accepts a controlled hex draft via `value` and `on_edit`. `parse_hex_color` accepts three or six ASCII hex digits with an optional leading `#`. Check the draft before saving. Picking a color emits uppercase `#RRGGBB`.

The sixteen chat swatches use the `--chat-*` tokens. Each has a name and a hex value, and a check marks the selection. Use the arrow keys in a swatch group. Drag across the plane for saturation and vertically for value, or tab to the separate Saturation and Value controls and use the arrow keys. Hue is a slider from 0 to 359 degrees. The picker keeps up to eight distinct recent colors for the current mount. Seed `initial_recent` with newest first.

## Choosing files

`FileDropzone` accepts multiple files through a native file button or a drop. Both paths apply `accept` and the inclusive per-file `max_bytes` limit. Combine comma-separated extensions, MIME types and groups such as `.bbmodel, image/png, audio/*`. A rejected entry has its own correction and remove button. A new selection replaces the previous local rejections.

1. Handle `on_choose(Vec<ChosenFile>)`. Each accepted file has `name`, `size` in bytes and `media_type`, which may be empty. On WASM, `file` holds the original `web_sys::File`.
2. Assign a unique ID to each file, even when names repeat. Add `file.queued(id)` to the controlled `files` list and start the transfer in the owner. Recheck size, format and content at the upload boundary.
3. Set the corresponding `FileEntry.status` to `FileStatus::Uploading(Some(percent))` or `Uploading(None)` for unknown progress. Report `Complete` only after confirmation, or `Error(message)` with a recovery step.
4. Handle `on_remove(id)` in the owner. Cancel any active transfer and remove its entry. The component never reads the bytes or starts, cancels or retries a transfer.

## Tags and multiple selections

Both controls take a `Vec<String>` as `value` and emit the entire replacement via `on_change`. Each committed value also has a hidden input named after the field ID. Check required collections on submit. Use `loading` while fetching options or values, and `disabled` when editing is unavailable.

- **TagInput** adds trimmed tags with Enter, comma or Add. Backspace in an empty draft removes the last tag. Set `max_tags` and optionally pass a `validate` callback that returns `Some(correction)` to reject a tag. Duplicate checks ignore case. A comma-separated batch commits only when every tag passes.
- **MultiSelect** takes a list of `Choice` values and stores their stable IDs. Search filters labels while selected chips stay visible. Tab or Down enters the [multi-select listbox](https://www.w3.org/WAI/ARIA/apg/patterns/listbox/). Up, Down, Home, End and typing move focus. Space or Enter toggles the focused option. Escape returns to search. Each option has a visual check and exposes `aria-selected`. Disabled choices are skipped and locked chips cannot be removed.

## Inline edits

`InlineEdit` displays the confirmed `value`. Click it or press Enter to edit. Enter or Save emits the draft through `on_save`. Escape or Cancel restores the confirmed value and calls the optional `on_cancel`. Set `pending` when a save starts, then update `value` on success or pass an `error` on failure before clearing `pending`. A failed save keeps the draft for correction. Clear stale errors on cancellation or success.

## Grouping and failed submissions

`FormSection` supplies a pixel heading, optional description and a responsive grid. A child with class `ui-form-wide` spans the columns. Use `Fieldset` with a concise `legend` for related controls. Its native `disabled` state applies to native descendants. Pass the same flag to custom controls with independent pointer or keyboard handlers.

Put `ErrorSummary` before the fields. On each failed submit, supply the errors together in field order and increment `submission` from zero. The heading announces the error count and the summary receives focus once per attempt. Each link moves focus to the field's ID. Keep the same instruction beside the field. Omit resolved entries and keep the counter stable during edits. With no errors the summary renders nothing. See [form notifications](https://www.w3.org/WAI/tutorials/forms/notifications/).

```rust
let errors = vec![FormError::new("map-name", "Map name", "Choose a unique name.")];
rsx! {
    ErrorSummary { id: "release-errors", submission: 1, errors }
    FormSection { id: "release", title: "Release details",
        Fieldset { legend: "Preview",
            TextField {
                id: "map-name", label: "Map name", value: name(),
                error: "Choose a unique name.", on_edit: move |text| name.set(text),
            }
        }
    }
}
```

## Review

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. Use **Advanced forms** in each theme at desktop, 390px and 320px. The static examples include forced hover, focus and press states. In a mounted form, verify keyboard focus across month boundaries, canceled edits, repeated failed submissions, mixed file batches and removal of selected items. Check coarse pointers, 200% text sizing, forced colors and reduced motion.
