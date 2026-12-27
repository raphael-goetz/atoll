# Studio screen patterns

Start with the [visual foundations](README.md) and [shared components](components.md). Each page answers one question. The patterns below describe how to arrange a screen when its data and actions are available to the signed-in person.

## Frame

Use one 56px header. The mark links to Home. Put the network name beside it, search in the middle, then Tern when available, notifications and the account menu. Put theme, shortcuts and sign out in that menu. Select a sole visible network automatically. With several networks, put the switcher in the header. Check permissions again on a network change.

Keep the header quiet while connected. If data is over 30 seconds old or the connection fails, add one line with the age of the last good reading and what Studio is doing. Remove the line on recovery.

Show the seven places below in order, subject to access. Put the copyable join address immediately above Settings when known. A yellow count means someone is waiting. At widths below 1200px use a rail with named icons and tooltips. Below 768px use a drawer.

## Places

| Place | Start here | Go deeper |
| --- | --- | --- |
| Home | Now at `/overview` shows health, useful figures, who needs help and what is open. | Trends at `/insights` shows changes over time. |
| Games | Use a gallery at `/games` and a separate New game flow. | Link to `/games/{key}` with the active `tab`. Show the game, tests and publishing decisions in context. |
| Servers | Start at `/groups`. Link Waiting players to `/queues` and Machines to `/machines`. | Give `/groups/{group}` an overview, console, files, settings and history. Keep links to individual copies. Fold older, stopped copies away. |
| Players | Put Online at `/players/live` and Everyone at `/players`. | Link Chat, Support and Reports to `/chat`, `/support` and `/reports`. Keep the list usable beside an open conversation. |
| Content | Group the library at `/operations/kraken` by type. Give items a picture, name and short second line. | Link to one entry, publishing, resource packs, versions and custom types. Distinguish development work from the live version. |
| Maps | Use a gallery at `/maps`. | Give the selected map space to fill the workspace. Keep its revision and camera linkable. |
| Settings | Use a section list at `/settings` for Appearance, Team and rights, Tern, Discord and webhooks, Data retention and Networks. | Link the Developer console at `/operations`. Keep installation-wide settings explicit. |

## Within a page

- Use one `PageHead`. A detail page has a short back link to its list. Follow the title with one line of context. Align actions to the right and wrap them below on narrow screens. Keep at most one raised blue action.
- Use `PageTabs` for related addresses. Mark the current link and let browser Back work. Focus the heading on a route change. Keep local focus through refreshes.
- Use figures without boxes, rows with hairlines and cards for individual things. Keep the table scrollable inside its region. Use a side panel when someone needs to move between rows while reading details.
- Use `Steps` for creation. Put advanced options and copyable identifiers in named disclosures. Show elapsed times with the full local time available on hover and to screen readers.
- Load each region in place. Explain an empty result and offer the next step. Keep real zeroes. Omit optional sections with nothing to show. Let a person retry just the failed region.
- Before a change, show “What will happen” in up to five short sentences. Identify the target, warn about affected players and put the raw changes under “Technical details”. Repeat the verb on the button. Confirm success only after the change is acknowledged. Offer Undo only when the change can be reversed.

## Keyboard and privacy

Open search with ⌘K, Ctrl K or `/`. Use arrows to move, Enter to choose and Escape to dismiss. Keep operation names behind a dotted query or the Developer console. Use `g` then `h`, `g`, `s`, `p`, `c` or `m` for the first six places. Use `n` for the page’s blue button and `?` for help. Leave typing and composition alone.

Remember safe interface choices such as a tab, a fixed filter, sort direction, disclosure state and theme. Check restored choices against current permissions. Keep player identities, searches, messages and drafts out of browser preferences and URLs. Test keyboard use, light and dark themes, 200% text and a 390px viewport.
