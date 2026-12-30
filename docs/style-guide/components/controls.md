# Actions and form controls

Use the components exported by `atoll_ui`. The caller owns the draft, selection and validation result. Send the value received by an event handler back to the component on the next render. Give each field and tab set a stable, document-unique ID. Use stable IDs for choices, even if labels change or the list is reordered.

## Actions

| Intent | `ButtonVariant` | Treatment |
| --- | --- | --- |
| Main next step | `Primary` | Solid action fill and contrasting ink |
| Alternative action | `Secondary` | Raised surface fill and hairline border |
| Confirm a destructive change | `Destructive` | Red fill and an explicit verb such as “Delete map” |
| Toolbar command | `Ghost` | Transparent at rest |
| Inline action | `Link` | Underlined label |
| Prominent play action | `Game` | Framed face with a visible press depth |

`Neutral` remains the default and looks like `Secondary`. `Quiet` looks like `Ghost`. All variants accept `ControlSize::Small`, `Medium` (default) or `Large`. Use `full_width` for a single action across a narrow column. A square `icon_only` action requires an `icon` and a meaningful `label`. The label also appears on hover or keyboard focus. Escape dismisses the hint.

Use `Button { label: "Create group", on_press: ... }` for a command. The default type is button. Set `submit: true` only for form submission. A button with `href` renders a real link in any variant. The visual `Link` variant alone leaves the element a button.

Keep button labels on one line. Use a toolbar for a row of commands in a constrained pane. When a translated label exceeds the available width, the visible text ends with an ellipsis and the native tooltip and accessible name retain the full label. In a password field, the input gives the Show or Hide action its full width.

The game button has a 2px translucent frame and a solid face with its own 2px light edge. Its label has a hard offset text shadow. Pressing moves the face down 6px by transferring the frame's bottom padding to the top. The outer target and adjacent controls stay put.

- Set `loading: true` to replace the contents with three pixel dots while preserving the original layout. Use `pending: "Saving draft"` for a visible progress verb. The latter takes precedence. Both keep focus, set busy and disabled ARIA states and block repeat activation. A busy link loses its destination until the operation finishes.
- Set `disabled` for an unavailable action. Use `described_by` to point to a visible explanation. Restore the original action and place a correction beside it if the operation fails.
- Use `Toggle` for a persistent button state such as a filter. Keep its label stable. The selected state adds a check and sets `aria-pressed`. Use `expanded` and `controls` on a disclosure button.

## Toolbar

Give `Toolbar` an accessible `label` and a list of `ToolbarAction::new(label, priority, handler)` commands. Set `subject` when repeated rows need a more specific name for **More**. Put one short search field or status in the leading child slot. The toolbar measures its own available width through CSS container queries, so a split pane can use the compact layout even on a wide screen.

| `ToolbarPriority` | Inline width | Typical use |
|---|---|---|
| `Primary` | All widths | One short action or two square controls |
| `Secondary` | At least 32rem | Common editing commands |
| `Tertiary` | At least 52rem | Less frequent commands |
| `Overflow` | Always in More | Extra commands in a variable-length list |

Keep the primary group small enough for a phone alongside **More**. Use `icon_only` to fit a square button with a meaningful accessible label. The menu shows full names and preserves the same handlers, toggle state, availability, pending text, descriptions and controlled elements. Tab reaches the group once. Left and Right cycle through available commands, Home and End reach the extremes, and Down opens **More**. An embedded field keeps its own Tab stop and editing keys.

## Field anatomy

`Field` places a visible label above the control, followed by its optional `hint` and `error`. A 6px gap separates the parts. Required and read-only states are written out. Errors remain visible and use an alert. The label uses the uppercase pixel face. Entered values, hints and corrections use the body face.

The library's fields already include this wrapper. For custom inputs, give the wrapper and native element the same `id` prop. Pass `required` to both, set `aria_invalid` when a correction exists and build `aria_describedby` with `described_by`. Its flags include the hint, error and unit in that order. A unit supplied by a custom control needs the ID `{id}-unit`.

```rust
let invalid = error.is_some();
let description = described_by("release-date", true, invalid, false);
rsx! {
    Field { id: "release-date", label: "Release date", required: true,
        hint: "Use the network calendar.", error,
        input {
            id: "release-date", name: "release-date", r#type: "date", required: true,
            aria_invalid: invalid.then_some("true"), aria_describedby: description,
        }
    }
}
```

Use `inline: true` for a checkbox with a clickable trailing label. Use `group: true` for a composite whose root references `{id}-label` with `aria-labelledby`. Set `label_id: true` when a native label must also name a related element. Validate on submission and keep drafts intact on failure. In the browser, call `focus_first_invalid` after rendering submission errors.

## Editing values

| Control | Behavior |
| --- | --- |
| `TextField` | Emits a string through `on_edit`. Optional `on_validate` runs on blur, native invalid events and further edits after the first validation. Existing `TextKind` choices, units, icons, autocomplete, autofocus and clearable inputs remain available. |
| `SearchField` | Includes a search icon and a named clear button when editable and nonempty. Clearing returns focus to the input. |
| `PasswordField` | Starts masked. Show and Hide operate on the same input. Choose the correct autocomplete purpose. Password values are omitted from server-rendered HTML. Never put secrets in gallery fixtures or hints. |
| `TextArea` | Starts with four rows. A hidden copy of the text measures wrapped lines. `autosize: false` enables manual vertical resizing. `counter: false` hides the count. The counter and `max_length` both use UTF-16 code units, as native textareas do. |
| `NumberField` | Keeps the editable draft as a string, including an empty field. Integer steppers use `min` (default 0), `max` and `step` (default 1). The buttons step from zero for an empty field and stay disabled for entries that cannot be read as an `i32`. Off-grid integers move to the next valid tick in the chosen direction. Use `TextKind::Number` for the plain numeric input. |

## Selection and keyboard operation

- **Switch** changes an immediate binary setting. **Checkbox** records a form choice. Space toggles either. An indeterminate checkbox announces “mixed” and draws a dash. The next activation selects it. Update both `checked` and `indeterminate` in the owner.
- **RadioGroup** takes a `Vec<Choice>` and the selected ID. Native radios share the group's form name. Arrow keys move the selection, Space checks the focused choice and disabled choices are skipped.
- **Slider** accepts `SliderValue::Single(40)` or `SliderValue::Range(20, 75)`. The default integer scale is 0 through 100. Values snap to ticks measured from `min`. A range uses two named, independently focusable native inputs with names `{id}` and `{id}-upper`. Each bounds the other, including at equal values. Use arrows to step and Home or End to reach that thumb's limits. Return the complete `on_change` value to the component.
- **Select** delegates short lists to the native picker. **ComboBox** filters a supplied collection. Down opens the list, Up and Down move over enabled choices, Enter commits and Escape discards the query. Tab leaves without committing. A saved option remains visible during refresh, failure and retry. A check identifies the saved choice independently of the active outline.
- **Tabs** use manual activation. Left and Right wrap over enabled tabs. Home and End reach the extremes. Enter or Space selects the focused tab. Only the selected panel receives the supplied children. A lowered face and a centered 2px bar mark the current tab. The strip scrolls horizontally in narrow layouts.

## Review

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. Check the Controls section in both themes at desktop, 390px and 320px. The static gallery forces hover, focus and press examples. Use a mounted Studio form to check editing and focus changes. Check 200% text sizing, forced colors and reduced motion. Targets start at 32px and grow to at least 44px on coarse pointers. Keep a 2px gap around the 2px keyboard focus ring.

Implementation and tests live in `crates/atoll-ui/src/controls.rs` and `crates/atoll-ui/src/controls/`. The gallery-wide ID and label checks run with `cargo test -p xtask --example ui-gallery`.
