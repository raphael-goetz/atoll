# Work panes

Use `PaneFrame` for one task and `PaneSplit` for two tasks that need to stay visible together. The [pane gallery](../../../crates/atoll-ui/src/panes/gallery.rs) includes both axes, editing and review states, connected and interrupted streams, and examples for documentation. Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html` to compare dark and light themes at desktop and phone widths.

## Frame and split

A frame takes a display `title`, optional accessible `label` and its children. Use the label to distinguish panes with the same title. Keep file names in their original case. Pass `commands` as a list of [toolbar actions](controls.md#toolbar). The optional `search` field stays in the row as commands move into **More**. The original `actions` slot still accepts custom content beside the title. Use `ui-pane-body` for a scrolling child and `ui-pane-foot` for a footer.

- Tab reaches the toolbar. Left and Right cycle through enabled buttons. Home and End reach the first and last. Native search and filter fields keep their editing keys and separate Tab stops.
- Full screen expands the mounted pane using the browser's Fullscreen API. Its square button follows the heading at every width, so it never truncates or moves into **More**. The tooltip and accessible name read Full screen or Exit full screen. Escape or Exit full screen returns to the layout. A blocked request leaves the pane in place and shows a message. A pane without commands or search has no toolbar.
- Give every split a unique `id`. Its `label` names the primary pane. Supply `primary` and `secondary` elements. The primary share defaults to 50%. Set `initial_percent` to change it and `stacked` for a horizontal separator. A running split stacks automatically below 768 CSS pixels of available width.
- Drag the separator or use Shrink and Grow. Left and Right adjust side-by-side panes, Up and Down adjust stacked panes. Each step is five percentage points. Home and End select 25% and 75%. Enter minimizes or restores the primary pane. Escape cancels a drag. The separator reports its axis, bounds, current share and controlled pane.

## Console and logs

In Studio, **Queued** means the host accepted the command for delivery.
The history has no execution receipt. Check the server log for the reply
before sending the command again.

Keep the target, environment and connection visible above the terminal. The transcript uses the dark palette in both themes, with monospace text, muted times and square severity tags. This keeps the fixed chat colors readable. The scroll region’s focus ring follows the surrounding theme. The command prompt and navigation sit outside the scrolling transcript.

Both viewers follow the latest output by default. Upward scrolling, starting a selection, searching or choosing Pause freezes a snapshot. The log region announces additions politely while following and switches off when paused. The pending count sits outside that region. Announce count reads it on request. Jump to latest and Follow resume explicitly and clear the search. State, severity, source and time filters survive the jump. An initial query or `start_paused` opens a frozen view.

Find uses literal, case-sensitive text. Enter and Shift+Enter move between matching records or commands. Wrap changes line layout. Copy history uses the displayed command states and output. Copy page uses the visible log page, including any gaps. Clipboard actions confirm success and explain how to copy manually when access fails.

- `ConsolePane` filters by command state. Its count includes new commands and updates to frozen commands. Enter submits only an exact, permitted single command directly. Other input goes to review. Up and Down recall redacted commands and Escape restores the unfinished draft. Disconnection, a mismatched scope or missing permission prevents execution. Keep the draft with the owning session and rotate the session ID when identity or grants change.
- `LogViewer` filters by level, source, time and message. A scoped `LogWindow` retains up to 5,000 records, displays 100 per page and batches browser updates every 100 ms. The text view is paused and selectable. Keep gaps visible during filtering. A separate export grant enables a review request for the filtered records. The owner must confirm scope and time bounds and recheck permission before download.

Construct `Transcript` from fields classified by the producer. Protected values never enter Studio. Only server output interprets the sixteen legacy §0–§f colors and §r reset. The renderer uses the chat tokens, mixing white into the darkest inks to preserve AA contrast. Decoration codes are ignored, including obfuscation. Unknown codes remain text. Search and copy omit recognized markers, even where a match spans several colors. Commands and drafts remain literal. HTML and terminal escape sequences never execute.

Give each stream a fresh ID and data window on authorization changes. The owner must cancel subscriptions on unmount or scope changes and reauthorize every intent. See [Studio requirements](../../requirements/platform.md) and [the authorization decision](../../adr/0013-security-and-privacy.md).

## Code and onboarding

`CodePane` takes a stable document ID, name, language, value and intent handler. The default preview is selectable. Set `editable` to use the native multiline field, Indent, Outdent and Save draft. Tab leaves the field. Control or Command plus S saves the current buffer. Activate a line-and-column diagnostic to select the affected range. Keep unsaved text in the parent across validation and save failures. Syntax colors are a lightweight lexical preview. Validation belongs to the owner.

Use `CodeBlock` for a short example. Its caption shows the filename, then falls back to the language or Text. Use one-based line numbers for emphasis. Long lines scroll inside the sample. Copy code preserves the source and omits the gutter and highlight labels.

```rust
rsx! {
    CodeBlock {
        filename: "lobby.toml",
        language: "TOML",
        code: "capacity = 64\nopen = true",
        highlight_lines: vec![2usize],
    }
}
```
