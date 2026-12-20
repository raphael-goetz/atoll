# Display and feedback

Use the exports from `atoll_ui` inside the Studio shell or a `UiRoot`. Run
`cargo xtask ui-gallery` and open `target/ui-gallery/dark.html#display` or
`target/ui-gallery/light.html#display` to compare examples. The gallery freezes
animations and shows hover, keyboard focus and press states side by side.

## Cards and empty collections

Give each `Card` one subject. The header takes a `title`, an optional `tag`
above it and an optional `action` next to it. Put related actions in `footer`.
Regular cards have 24 px padding, compact cards 16 px. The edge brightens on
hover. Only a card with `href` has a stretched heading link. The header and
footer controls stay independently reachable.

```rust
rsx! {
    Card {
        title: "Beacon Point",
        tag: rsx! { Tag { label: "Lobby", tone: TagTone::Green } },
        media: rsx! { img { src: "/maps/beacon.png", alt: "The west pier at sunset" } },
        footer: rsx! { a { href: "#revisions", "Compare revisions" } },
        KeyValue { items: vec![
            ("Revision".into(), "v18".into()),
            ("Spawn".into(), "48, 72, −16".into())
        ] }
    }
}
```

The optional square `media` slot crops an image to fill the width. Use an
empty `alt` for decorative artwork. For meaningful SVG art, supply an image
role and a name. Keep the last confirmed content on screen after a disconnect.
Set `last_updated` to a formatted timestamp with a time zone to show the stale
indicator.

Use `EmptyState` for an empty collection or a failed read without usable data.
Supply a short `title`, one sentence of `guidance` and a permitted `action`.
For first use, `illustration: true` replaces the default glyph with a decorative
pixel island. The compact layout aligns the message to the start of the row.

| `EmptyKind` | Appropriate next step |
|---|---|
| `FirstUse` | Offer a primary Create or Import button. |
| `NoMatches` | Offer to clear filters. |
| `Unavailable` | Explain what failed and offer Retry. |
| `MissingAccess` | Explain which capability is needed. Omit actions the viewer cannot take. |

## Short labels

| Component | Use |
|---|---|
| `Tag` | Name a category above a heading. `TagTone` supports Neutral, Red, Blue, Yellow, Green, Pink and Amber. [Section headers](sections.md#composition) use the default `Medium` size. Use `TagSize::Small` in dense rows. It tightens padding and line height while keeping the pixel face at 1 rem. |
| `Badge` | Identify a tier with a readable `label` and an optional `Rarity`. Omit the rarity for an unknown tier. |
| `StatusPill` | Describe an operational state with a glyph and a name. The existing component name stays the same with square corners. An optional `label` overrides the state name. The owner announces significant changes once. |
| `Kbd` | Show one key per `label`, with visible separators between simultaneous keys. Bind any shortcut on the actual control. |
| `Divider` | Mark a thematic break. Set `vertical: true` in a row or `decorative: true` for a purely visual rule. |
| `KeyValue` | Supply ordered term and value pairs. Include units in the formatted values. The description list stacks terms above values in narrow containers. |

## Persistent messages

Place an `Alert` near the affected control. Use a `Banner` across a section
when the message affects the whole view. Both take a `title`, `body`,
`tone`, optional `actions` and optional `on_dismiss`. Include the consequence
in the title and describe the recovery path in the body.

| `AlertTone` | Example | Announcement |
|---|---|---|
| `Info` (default) | A preview is ready. | Polite status |
| `Success` | The server confirmed a save. | Polite status |
| `Warning` | Capacity is nearly exhausted. | Polite status on a yellow field with dark ink |
| `Danger` | A deployment failed and needs immediate attention. | Assertive alert |

The live region contains the severity, title and explanation. The actions and
named dismiss button sit outside it. Omit `on_dismiss` for a persistent
condition. On dismissal the owner removes the message and restores focus to
a relevant control if the dismissed message had focus. Keep actions available
until the issue is resolved or the viewer dismisses the message.

## Loading and measurements

```rust
rsx! {
    Progress { label: "Prepare tiles" }
    Progress { label: "Render coast", value: 13.0, max: 20.0, variant: ProgressVariant::Pixel }
    Meter { label: "Memory", value: 5.5, max: 8.0, unit: "GiB" }
}
```

- Use `Progress` for work with an end. The default `Bar` is continuous. The
  `Pixel` variant draws 20 segments. Both expose the original task units to
  assistive technology and show a percentage. Omit `value` for unknown
  completion. Invalid totals and nonfinite values also produce an
  indeterminate bar without `aria-valuenow`.
- Use `Meter` for a bounded reading. Both components default to a 0–100
  range and clamp finite values to the bounds. A meter also accepts `min`
  and `unit`. Missing or nonfinite samples and invalid ranges show “No
  reading” and omit the numeric role.
- `Spinner` announces its `label` politely. Prefer a specific activity such as
  “Loading maps”. Place one status outside the busy region. Use `Skeleton`
  lines inside the region with `aria_busy: "true"`. They are decorative.
  Remove the busy state when the result arrives. Reduced motion stops the
  shimmer, moving bars and spinner while the labels remain readable.

## Player portraits

`Avatar` takes a `name`, an optional trusted image `src` and an optional
`status`. Use `AvatarSize::Small`, `Medium` (default) or `Large` for 32, 48
or 80 px at the default text size. Player heads stay square and pixelated.
Missing or failed images fall back to initials. A blank name uses a question
mark with the accessible name “Unknown player”.

For a standalone portrait, the full name is the image alternative. Beside
the same visible name, set `decorative: true` to suppress the duplicate.
The status dot keeps a distinct glyph and an accessible name in either case.
Give `AvatarGroup` a collective `label` and a stable key per player when
iterating. The group wraps onto additional rows.
