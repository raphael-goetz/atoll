# Content editors

[Component index](../components.md) · [Work panes](panes.md) · [Gallery examples](../../../crates/atoll-ui/src/editor/gallery.rs)

Use these components with authorized drafts and revisions. Keep the network, environment and document visible in the surrounding screen. Return edited values to the component immediately, including invalid drafts. The owner handles saving, version conflicts, permissions and publishing. See [Kraken requirements](../../requirements/cms.md) and [Studio architecture](../../adr/0007-studio.md).

Give each editor and JSON search field a document-unique `id`. Reserve IDs beginning with that ID and a hyphen for its controls. Key mounted components by document and permission scope so switching revisions or users clears local selections, search terms and expanded rows.

## Write and preview Markdown

`MarkdownEditor` takes `id`, `label`, `value` and `on_change`. Pass `error` to associate a correction with the source. Set `read_only` or omit `on_change` to leave the source selectable with formatting actions removed. The count includes Markdown punctuation and line breaks and counts Unicode scalar values.

```rust
let mut message = use_signal(|| String::from("## Welcome to the reef"));
rsx! {
    MarkdownEditor {
        id: "lobby-greeting",
        label: "Welcome message",
        value: message(),
        on_change: move |next| message.set(next),
    }
}
```

At 768 CSS pixels of available pane width, source and preview sit side by side. Narrower panes show Write and Preview tabs. Left and Right switch tabs, Home opens Write and End opens Preview. Use `start_in_preview` for a phone review. Both panels stay mounted so changing tabs preserves the selection. The toolbar uses the [pane keyboard controls](panes.md#frame-and-split). Tab leaves the textarea.

| Action | While writing | Result |
|---|---|---|
| Bold | Ctrl or Command + B | Toggle strong emphasis |
| Italic | Ctrl or Command + I | Toggle emphasis |
| Link | Ctrl or Command + K | Keep selected text as the label and select the destination for replacement |
| Code | Toolbar | Wrap inline code, allowing embedded backticks |
| Heading, List, Quote | Toolbar | Toggle a level-two heading, bullet or quote prefix on each selected line |

Inline actions at the caret insert a selected placeholder. Formatting restores focus to the textarea. During text composition the editor leaves keyboard shortcuts alone.

Use `MarkdownView { source: message() }` for a standalone reading surface. It renders CommonMark headings, lists, emphasis, links, quotations and code with Studio typography. Fenced and indented samples use [CodeBlock](panes.md#code-and-onboarding). Raw HTML appears literally. Only HTTP and HTTPS links with an explicit host and `mailto:` destinations are clickable. Links carry `rel="noopener noreferrer"`. Other destinations keep their labels. Images display their descriptions without making requests.

## Compare revisions

Pass the original as `before` and the proposal as `after` to `DiffView`. Give `label` a document name. `mode` sets the initial layout. Reviewers can switch between `DiffMode::Unified` and `DiffMode::Split` in the toolbar. Long lines wrap, and the named comparison region scrolls on small screens.

Line numbers are one-based in each revision. Plus and minus signs distinguish additions and removals. A replacement contributes one of each. Underlined highlights identify changed words, and a line-ending label explains differences such as a missing newline. The default `context` is three unchanged lines beside each change. Show and Hide toggle only the indicated group. Identical revisions display “No changes”.

## Inspect JSON

`StructuredView` takes a `serde_json::Value`, the search field `id` and an optional `label`. The root starts open. Set `initially_expanded` to open nested collections too. Use the disclosure beside a collection for one level or Expand all and Collapse all for the document. Each array shows up to 100 items at first. Show more loads the next 100 and moves focus to the first newly shown item.

Find matches literal, case-sensitive text in the displayed JSON keys and scalar values. Set `initial_query` to open a filtered view. Search includes later pages, highlights matching text and preserves original indices. Clearing the search restores the previous expansion and page state.

Copy path uses a JSON Pointer. For example, the first item under `routes` is `/routes/0`. A slash in a key becomes `~1` and a tilde becomes `~0`. The root has an empty pointer and no copy action. If clipboard access fails, the path appears for manual copying.

## Edit configuration rows

`KeyValueEditor` takes `id`, `label`, ordered `rows` and an `on_change` handler for the complete draft. Use `KeyValueRow::new(id, key, value)` with a stable, unique numeric ID. Keep the ID when the key changes or the row moves. New rows get an ID from the editor.

- **Add row** focuses the new key. Removing a row focuses the next surviving key, the previous key or Add row.
- **Move up** and **Move down** work with mouse, touch and keyboard. Alt + Up or Down also moves the focused row. A status message announces the new position.
- **Validation** flags empty and duplicate keys. Comparison trims surrounding whitespace and preserves case. Values may be empty. Use `validate_key_values(&rows)` to check these rules before saving. Supply schema or server corrections as `errors`, a `BTreeMap<u64, KeyValueErrors>` keyed by row ID. Clear stale corrections when the draft changes.
- **Disabled** blocks edits and reordering. Explain the reason near the editor and keep the last known rows visible during refresh.

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. Choose Content editors in the index or open `target/ui-gallery/dark.html#editor` and `target/ui-gallery/light.html#editor` directly. The gallery is static. Verify selection, clipboard access, keyboard navigation and focus return in a mounted Studio screen.
