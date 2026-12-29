# Overlays, commands and notifications

Use an overlay to keep the current task in view. Give every instance a stable, document-unique `id` without spaces. Keep the invoker mounted while the overlay is open. The components derive their title, description, trigger and option IDs from that ID.

## Choose a surface

| Component | Use | Initial focus | Outside pointer |
| --- | --- | --- | --- |
| `Modal` | Explanation, form or confirmation | Heading, first enabled field or Cancel, respectively | Requests dismissal except for confirmations |
| `ReviewDialog` | Scoped operation with consequences, authorization and connection state | Cancel | Ignored |
| `AlertDialog` | Short destructive choice, such as discarding a local draft | Cancel | Ignored |
| `Drawer` | Navigation, properties or assistant | Heading, or the assistant's editor | Requests dismissal when floating |
| `Sheet` | Temporary panel at `Side::Top`, `Right`, `Bottom` or `Left` | Heading | Requests dismissal |
| `CommandPalette` | Find an authorized destination or request review | Search field | Requests dismissal |
| `Popover` | Supplementary controls beside their trigger | Heading | Closes |
| `Tooltip` | Extra plain text for a visibly named action | Remains on the action | Leaves after hover and focus end |
| `DropdownMenu`, `ContextMenu` | Related commands or controlled checks | First item, or last when opened with Up | Closes |
| `ToastStack` | Feedback for a result | Unchanged | Unchanged |

## Modal behavior

Mount modal components conditionally. In the browser, a native dialog enters the top layer, makes the background inert and locks document scrolling. Tab and Shift+Tab wrap inside the active dialog. Escape follows the same cancellation path as Close. Inner menus and tooltips handle Escape first. Only a press and click both on the scrim count as an outside click. A drag across the edge leaves the panel open.

The owner handles dismissal and removes the component. Protect dirty drafts there. On removal, focus returns to the connected invoker. If the operation removed that control or navigated elsewhere, focus the changed record or new heading after the transition. Place owned notifications inside the dialog so they remain reachable.

- `ModalKind::Form` allows 640 px. Other modals use 480 px. Keep long explanations in the scrolling body. The owner supplies actions and guards its own submissions. `pending: true` blocks dismissal.
- `ReviewDialog` preserves the original review. A changed scope, changed action or effect, missing permission, offline connection or unresolved conflict prevents confirmation. Show the consequence and the affected network, environment and target before invoking the server. Remount to review a different operation. Server authorization remains mandatory.
- `AlertDialog` uses `role="alertdialog"`, a heading, a short description and two shared buttons. Supply a specific verb and object. `disabled` blocks the destructive action only. A `pending` label guards both choices and Escape. Keep the reason for an unavailable action in the description.
- `Drawer` uses logical start for navigation and end for inspectors and assistants. Changing `docked` keeps the same mounted body. A docked drawer is a complementary landmark without a trap, backdrop or scroll lock. Sheets use physical edges and default to the right.

```rust
rsx! {
    if discarding() {
        AlertDialog {
            id: "discard-map", title: "Discard map changes?",
            description: "The draft will be removed. The published map stays online.",
            action: "Discard draft",
            on_cancel: move |_| discarding.set(false),
            on_action: move |_| discard_draft.call(()),
        }
    }
}
```

## Anchored surfaces

The preferred `side` flips when space runs out and the opposite side has more room. Both coordinates shift to keep an 8 px viewport inset. Oversize panels scroll internally. The browser remeasures on scroll, resizing and movement of a parent overlay. Mount popovers and menus inside their owning dialog. Avoid transformed or clipping ancestors that establish a new containing block for fixed descendants.

A `Popover` owns its trigger, title and Close action. Tab can leave. Moving focus outside closes it without pulling focus back. Escape and Close restore focus to the trigger.

Use the optional `icon` on a `Popover`, `DropdownMenu` or `ContextMenu` for a leading glyph. The icon is decorative. Keep a visible label. When multiple menus share the same label, supply the row or card name as `subject`. For example, `label: "Actions", subject: "reef-02"` gives the button the accessible name “Actions for reef-02”. The menu takes its name from the button.

A `Tooltip` supplies the action's additional description through `aria-describedby`. Keep the visible `label` meaningful by itself. Keyboard focus shows the hint immediately. Pointer entry waits 400 ms by default, configurable with `delay_ms`. A short exit delay allows the pointer to move onto the hint. Escape dismisses it without moving focus. Put required instructions in the view and interactive content in a popover.

Both menus have a visible button. A context menu also accepts right-click on its content, Shift+F10 or the context-menu key. Give each leaf and branch a distinct ID. `on_select` receives the chosen leaf ID. The owner updates any checked state and implements advertised shortcuts.

```rust
rsx! {
    DropdownMenu {
        id: "build-options", label: "Options", subject: "Build 18", icon: Glyph::Settings,
        items: vec![
            MenuItem::new("rename", "Rename").icon(Glyph::Files).shortcut("F2"),
            MenuItem::new("watch", "Follow updates").checked(following()),
            MenuItem::new("export", "Export").submenu(vec![
                MenuItem::new("download", "Download archive").disabled(!can_download),
            ]),
        ],
        on_select: choose_option,
    }
}
```

Up and Down wrap, Home and End reach the boundaries, and typing searches by label. Repeat an initial to cycle matching rows. The prefix resets after 600 ms. Disabled rows stay discoverable but cannot activate. Right opens a submenu. Left or Escape returns to its parent item. Enter and Space activate the focused button. Escape at the root and selecting a leaf return to the menu button or the child that invoked the context menu by keyboard. Tab leaves the menu.

## Commands and feedback

Pass permitted commands in display order. Search matches group, label and context without changing the displayed casing. The field retains focus while Up and Down update the active option. Enter emits a navigation or review intent. A pending query hides stale choices and permits typing. An error takes precedence, announces the problem and keeps the field focusable and read-only. An empty match offers Clear. A one-command catalog uses a compact hint strip.

Keep one `ToastQueue` per owning view. Use a fresh ID for every result. The queue suppresses duplicate IDs and identical messages without actions. Notices with the same action label can lead to different records. The queue shows three notices in arrival order and promotes waiting entries on removal. Handle `ToastIntent::Dismiss(id)` with `queue.dismiss(id)`. Handle `ToastIntent::Act(id)` in the view and remove the notice when resolved.

| Kind | Announcement | Lifetime |
| --- | --- | --- |
| `Neutral`, `Info`, `Success`, `Warning` | Polite status | Until dismissed or resolved |
| `Danger` | Assertive alert | Until dismissed or resolved |
| `Copy` | Polite status with the information tone | Six visible seconds for a duplicate result shown elsewhere |
| `Saved`, `Error` | Same as `Success`, `Danger` respectively | Until dismissed or resolved |

Actions always persist. The timer pauses during hover, keyboard focus and hidden-page time. The close button and a horizontal swipe of at least 64 px both request dismissal. A focused notice returns focus to the previous control when removed. Use text that explains what happened even without the icon or colored edge.

## Appearance and checks

Use flat square panels with `--stroke-strong` edges over `--scrim`. Dialog headings use `--type-metric`. Drawer, popover and toast titles use `--type-subhead`. Use the shared `Button` for dialog actions, including Cancel. Menu labels and keycaps use `--type-label`, and search groups use `--type-eyebrow`. Keep descriptions and command context in body text. Pair highlighted matches with an underline. Floating dialogs, drawers and sheets fill screens below 768 px. Reduced motion removes entry animations.

Run `cargo xtask ui-gallery` and open `target/ui-gallery/index.html`. The catalog shows static open surfaces in normal flow. Check both themes at desktop, 320 px and 390 px, including long labels and 200% text sizing. In a running Studio view, verify initial focus, both Tab boundaries, nested Escape, return focus, backdrop drag, scroll lock, viewport flipping and paused toast dismissal. The static gallery alone cannot exercise browser events.
