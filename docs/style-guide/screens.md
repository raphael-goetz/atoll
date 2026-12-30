# Studio screen patterns

Start with the [visual foundations](README.md) and [shared components](components.md). Each page answers one question. The patterns below describe how to arrange a screen when its data and actions are available to the signed-in person.

## Frame

Use one 56px header. The mark links to Home. Center search and keep Tern, when available, beside the account menu. The menu holds the signed-in name, theme, **Show technical details**, keyboard shortcuts and sign out.

Select a sole visible network automatically. Omit the name if it is still “default”. With several networks, put the switcher in the header. On phones keep the control and omit the name. Check permissions again on a network change.

Keep the header quiet while connected. If data is over 30 seconds old or the connection fails, add one line with the age of the last good reading and what Studio is doing. Remove the line on recovery.

Lists and overviews use the shared display hooks to show the last good answer while refreshing it. Studio keeps up to 96 answers for two minutes in memory, matched by operation, input, network and current rights. A missing record clears its answer. Lost access or a session change clears the workspace. Always read messages, cases, privacy requests, editor fields, permissions, plans, passwords and one-time values fresh. Check action targets again before use. Announce loading immediately and wait 300 ms before showing a placeholder.

Show the seven places below in order, subject to access. Put the copyable join address immediately above Settings when known. Count work needing attention beside Home and unanswered requests beside Players. At widths below 1200px use a rail with named icons and tooltips. Below 768px use a drawer and put the highest count on its button.

## Places

| Place | Start here | Go deeper |
| --- | --- | --- |
| Home | At `/overview`, lead with what needs attention. Link the figures to Players, Games and Trends. | Trends at `/insights` shows changes over time. |
| Games | Use a gallery at `/games` and a separate New game flow. | At `/games/{key}`, put the map and recent rounds on Overview. Keep Rules and Versions linkable. |
| Servers | Start at `/groups`. Link waiting players to `/queues`. The only machine opens beside the list, several have a page. `/machines` leads to both. | Give `/groups/{group}` an overview, console and files. Keep history and copy counts on Overview. |
| Players | Show online players first at `/players`. Keep `/players/live` working. | Keep Chat at `/chat`. Open the Inbox from both `/support` and `/reports`. |
| Content | Group the library at `/operations/kraken` by type. Give items a picture, name and short second line. | Link to one entry, publishing, resource packs, versions and custom types. Distinguish development work from the live version. |
| Maps | Use a gallery at `/maps`. | Give the selected map space to fill the workspace. Keep its revision and camera linkable. |
| Settings | Group team access, connections and installation settings at `/settings`. | Link the Developer console at `/operations`. Keep older links working. |

## Within a page

- Use one `PageHead`. A detail page has a short back link to its list. Follow the title with one line of context. Align actions to the right and wrap them below on narrow screens. Keep at most one raised blue action.
- Use at most three `PageTabs` for distinct views. Mark the current link and let browser Back work. Focus the heading on a route change. Keep local focus through refreshes.
- Make the entire row or card a link. Reserve buttons for separate actions. Keep a table scrollable inside its region. Use a side panel when someone needs to move between rows while reading details.
- Put identifiers and diagnostics in one **Technical details** disclosure at the end. Hide it until the reader enables it for this browser. Keep details needed to resolve an error available regardless of this setting.
- Load each region in place. Explain an empty result and offer the next step. Keep real zeroes. Omit optional sections with nothing to show. Let a person retry just the failed region.
- Before a change, show “What will happen” in up to five short sentences. Identify the target, warn about affected players and put the raw changes under “Technical details”. Repeat the verb on the button. Confirm success only after the change is acknowledged. Offer Undo only when the change can be reversed.

## Keyboard and privacy

Start search with up to six actions under **Do**, followed by the available places under **Go to**. Typing reveals other pages, names and recent choices. Call a page by its title and let its other names find it. A player’s name opens their panel. Offer to look for a name among earlier players when nobody online has it. **Latest changes** opens the live feed in a side panel. Use a short verb and the authorized name for an action such as “Answer Guest42”.

Open search with ⌘K, Ctrl K or `/`. Use arrows to move, Enter to choose and Escape to dismiss. Keep operation names behind a dotted query or the Developer console. Use `g` then `h`, `g`, `s`, `p`, `c` or `m` for the first six places. Use `n` for the page’s blue button and `?` for help. Leave typing and composition alone.

A press on a place in the menu opens its first page. Only the tabs of Players are remembered. Remember other safe interface choices such as a fixed filter, sort direction, disclosure state and theme. Check restored choices against current permissions. Keep player identities, searches, messages and drafts out of browser preferences and URLs. Test keyboard use, light and dark themes, 200% text and a 390px viewport.
