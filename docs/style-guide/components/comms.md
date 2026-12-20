# Support and moderation

Use the [conversation and desk components](../../../crates/atoll-ui/src/comms.rs) inside the [support and moderation layouts](../screens.md). The gallery entry is `#comms`. Use a unique DOM ID for each control and reserve its suffixed IDs for labels, rows and menus.

Supply only the records and actions this viewer may see. The owner handles subscriptions, permissions, operation requests and acknowledgements. Key each view by network, environment and ticket or case. Remove restricted data and cancel subscriptions when access changes. Keep staff notes out of replies, notifications and player-visible evidence. See [moderation requirements](../../requirements/moderation.md) and [the authorization decision](../../adr/0013-security-and-privacy.md).

## Conversation

Keep the ticket heading and composer outside the scrolling `ChatThread`. Pass a bounded window of `ChatMessage` records in oldest-first order with stable IDs. Localize day headings, times and mute expiry in the same time zone. Adjacent messages with the same day share a separator. Set `first_unread` to the first unread ID in the window. The count includes that message and everything after it.

- The keyboard-focusable log announces additions politely. Scrolling up, selecting text, loading older history or choosing Pause following stops automatic scrolling and announcements. Prepend history with existing IDs intact so the old content keeps its position. Omit `on_load_older` when history is exhausted.
- Jump to latest focuses the transcript and resumes following. Use `on_jump` to request a read acknowledgement. Update the unread boundary from confirmed state.
- A `Message` shows the author's role, portrait, time, edit mark and delivery state. Supply a decorative `avatar` element or use the initials fallback. Bodies preserve line breaks and literal text, including formatting codes. Show Failed until the original request is retried or acknowledged.
- Hover or focus reveals message actions. On touch the trigger stays visible. Open it with Enter, Space or an arrow, then use Up, Down, Home, End or typeahead. Escape returns focus. The owner receives the message ID and `MessageAction` for replies, plain-text clipboard copying, reports, moderation review, retries and reaction toggles. Omit `on_action` for read-only history. Grant `can_moderate` only for authorized reviewers.
- Place `TypingIndicator` outside the log while someone is writing. Three square dots accompany the text and disappear under reduced motion. `Presence` pairs Online, Away, Busy, Offline or In game with a mark. In game also shows the server name in its original case.

### Writing a reply

Keep `Composer` controlled through `value`, `on_edit` and `on_send`. A quick reply appends a new line to an existing draft and returns focus to the field. Longer templates belong in `CannedReplies`. Both leave the sender in control of sending.

| Input or state | Behavior |
|---|---|
| Enter or Send | Submits the original draft once per activation. Blank text requires `has_attachments`. |
| Shift+Enter | Inserts a line break. Other modified keys and IME composition retain browser behavior. Holding Enter cannot repeat a send. |
| Character limit | The growing field, counter and quick replies use native UTF-16 length. An oversized restored draft stays editable and cannot be sent. |
| Attachments | Supply named file controls in `attachments`. Keep files and upload state with the owner. Set `has_attachments` when files are ready to send. |
| Muted or unavailable | `SenderMute` supplies the reason and end time. Use `disabled_reason` for other interruptions. The draft stays visible and all sending tools are disabled. |
| Pending or failed | Set `pending` when submitting. Keep the draft and files until acknowledgement. On failure release the pending state and supply a safe correction in `error`. |

## Support desk

`TicketCard` shows the subject, requester, priority, status, assignee and response deadline. Update `sla_seconds` from the owner's clock. Positive values show time left, zero says Due now, negative values show time overdue, and an absent value means there is no active deadline. The timer never announces every tick.

`TicketInbox` filters by status, priority and assignee together. Up, Down, Home and End move between equivalent checkboxes or open buttons in the visible list. Space toggles a checkbox. Enter opens a focused ticket button. When opening a ticket, focus its heading and retain the inbox position for return.

Apply `TicketIntent::Select` to the supplied IDs and feed the new selection back through `Ticket.selected`. Select all shown and bulk actions affect only visible tickets. The owner supplies permitted `bulk_actions` and reviews their scope before dispatch. Stale data remains readable with its last update time and bulk writes disabled.

`CannedReplies` searches template titles and bodies with the shared combobox. Arrow keys move through results, Enter chooses a template and Escape closes the list. Resolve the ID from `on_pick` against the current templates and insert the text into the active draft for review.

## Reports and decisions

Use `ReportCard` for the reported player, reason and reporter count. Supply `ReportEvidence` as preceding text, the reported message and following text. The highlighted message has its own visible label. Use `ReadState::Empty` for unavailable evidence. A reporter count alone never triggers an action.

`ModerationActionBar` takes the current `Scope`, allowed actions, reason templates and a controlled `ModerationDraft`. Keep a separate draft for each case. Require a current reason and a nonblank staff note. Disable the bar with a visible explanation during a claim conflict or when required evidence is missing.

- Warn and Kick have no duration. Mute and Ban offer 15 minutes, one hour, one day or a positive whole number of custom minutes. Permanent requires the owner's explicit `allow_permanent` grant.
- Review ban opens a destructive confirmation with the player, network, environment, reason and duration. Changing the reviewed request or losing access blocks confirmation. Cancel returns to editing.
- Validate the resulting `ModerationRequest` against the current case revision, target, hierarchy and duration policy on the server. Keep `pending` set until the decision is acknowledged.
- `SanctionBadge` shows issued, remaining, expired, permanent or revoked state. Update the remaining duration from the owner's clock. A revoked decision stays visibly revoked. `CaseTimeline` uses the shared timeline to show report, review, action and appeal events in supplied revision order.

## Notifications

Supply the complete authorized feed in display order to `NotificationCenter`. The [popover trigger](overlays.md#anchored-surfaces) pairs a decorative `Glyph::Bell` with the unread count. A polite live region announces changes. Events share a group by day and retain their order within it. Opening the popover leaves read state unchanged. Escape and Close return focus to the bell. Supply `on_open` for actionable entries.

Mark all read invokes `on_mark_all_read`. Hold `marking_read` during the write and replace the items after confirmation. Show the empty panel only when there are no events. An all-read feed keeps its history.

## Review

Run `cargo xtask ui-gallery` and compare `target/ui-gallery/dark.html#comms` and `target/ui-gallery/light.html#comms` at desktop and phone widths. The [gallery](../../../crates/atoll-ui/src/comms/gallery.rs) is static. In a mounted view, check a keyboard-only reply, IME input, prepending while a reply arrives, filtered bulk selection, focus return after cancelling a ban and the notification read acknowledgement.
