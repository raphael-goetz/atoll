# Add a page to Studio

You'll add a **Backup history** tab where an owner can list saved copies and request another one.

**You need** a [source checkout and Rust](first-change.md) with the `wasm32-unknown-unknown` target.
Run commands from the repository root. To try the tab in a browser, use an **Owner** account on
a test installation with [backups turned on](backups.md).

## Does it need a page?

1. Check the [screen layouts](../style-guide/screens.md). Keep the menu short. Put related
   controls in a section. Give a second view a tab if people need a link to it.
2. Start from **Settings** → **This installation** → **Kept backups**. Give the list an
   address of its own for practice. Leave setup and restore instructions where they are.

The `atoll-studio` crate runs in the browser as WebAssembly. A route maps an address to a Dioxus
component, a Rust function that draws part of the page with `rsx!`. [Workspace](../../crates/atoll-studio/src/workspace.rs)
puts it in `StudioFrame` with navigation and search. Its `Session` supplies the network,
API client and catalog of operations the account may use. An operation is a named request
shared with the CLI, HTTP and MCP. Pages can read on open or follow [live events](../../crates/atoll-studio/src/live.rs).

| You need | Use these [atoll-ui components](../style-guide/components.md) and Studio helpers |
| --- | --- |
| List or table | `page::Row` for one item, `DataTable` to compare columns |
| Form | `TextField`, `Select` and [form controls](../style-guide/components/forms.md) |
| Dialog | `Modal` |
| Confirm a write | Studio’s [Confirm](../../crates/atoll-studio/src/confirm.rs), through `Save` in Settings |
| Empty page or failed read | `EmptyState` or `page::Trouble` with a retry |
| Status dot with words | `page::StateText` with a `Mood` draws a small square beside the label |
| Main button | `Button` with `ButtonVariant::Game` |

**It worked if the page has one job and at most one raised blue button.**

## Give the tab an address

1. In [main.rs](../../crates/atoll-studio/src/main.rs), add `HistorySettings` to the
   `settings::{…}` import. In `Route`, put these lines after `RetentionSettings`.

   ```rust
   #[route("/settings/history?:network")]
   HistorySettings { network: Option<String> },
   ```

   Add `| Self::HistorySettings { network }` after the retention line in `network_field`
   to read the network from a link. In `with_network`, copy the retention arm and replace
   both `RetentionSettings` names with `HistorySettings` to stay on the tab when switching networks.
   Add `"/settings/history",` beside `"/settings/retention",` in
   `new_addresses_round_trip_and_switching_networks_drops_detail_targets`.
2. In [workspace.rs](../../crates/atoll-studio/src/workspace.rs), add
   `Route::HistorySettings { .. } => "Backup history",` to the title match in `ScopedWorkspace`.
   In [navigation.rs](../../crates/atoll-studio/src/workspace/navigation.rs), put
   `| Route::HistorySettings { .. }` after `RetentionSettings` in `Place::of` to keep **Settings**
   selected. Rust error `E0004` names the variant if you miss a match arm.
3. In the [host](../../crates/atoll/src/studio.rs), add `"/settings/history",` after
   `"/settings/retention",` in the `index.html` loop. A missing path can work inside Studio
   but return HTTP 404 on reload. The [host test](../../crates/atoll/tests/studio.rs)
   `development_directory_and_api_share_a_listener` lists missing paths.

**It worked if both programs have the path.** Only the Rust route in Studio includes `?:network`.

## Show the tab to the right people

1. In [settings/mod.rs](../../crates/atoll-studio/src/settings/mod.rs), add `History,` after
   `Retention,` in `Section`. In `title` add `Self::History => "Backup history",`. In `route` add
   `Self::History => Route::HistorySettings { network },`. Put this next to `NetworkSettings`.

   ```rust
   #[component]
   pub(crate) fn HistorySettings(network: Option<String>) -> Element {
       rsx! { Layout { section: Section::History } }
   }
   ```

2. In `sections`, after the retention check, add `if global("backup.list") { list.push(Section::History); }`.
   [Backups](../../crates/atoll-ops/src/backups.rs) cover **all networks**. Use the installation client
   with the global catalog. The network catalog omits `backups.read` even for an owner.
3. In `Index`, append `Section::History` to the `first` list for **This installation**.
   In `Layout`, extend `Section::Networks | Section::Retention` with `| Section::History`.
   Append `Section::History` to the list in that arm too. `Layout` draws the heading with
   `PageHead`. Without the list entry, `PageTabs` will leave out the link.
4. Extend the retention branch as shown. Keep it below `!allowed.contains` to check direct links.
   The existing `create` checks for `backup.create`. Only the button needs `backups.run`.
   The host checks permissions again on every call.

   ```rust
   } else if section == Section::Retention {
       crate::retention::Settings { client, can_change:offers(global,crate::retention::CHANGE) }
   } else if section == Section::History {
       about::restore::History { client, create }
   }
   ```

5. In [settings/about.rs](../../crates/atoll-studio/src/settings/about.rs), change
   `mod restore;` to `pub(super) mod restore;`. Otherwise Rust says the module is private.

**It worked if an owner sees the tab and a builder sees the access message on a direct link.**

## List copies and review a request

1. Add this after `Copies` in [restore.rs](../../crates/atoll-studio/src/settings/about/restore.rs).
   A signal holds a value between renders. Setting `request` opens [Save](../../crates/atoll-studio/src/settings/change.rs).
   It asks for a plan, shows what will change and applies that plan only after confirmation.

   ```rust
   #[component]
   pub(crate) fn History(client: Signal<Client>, create: bool) -> Element {
       use super::{ButtonVariant, Change, Save, Session};
       use atoll_ui::page::Trouble;

       let session = use_context::<Session>();
       let (mut copies, since) = use_kept(move || async move {
           read::<Vec<Generation>>(&client(), "backup.list", &json!({})).await
       });
       let mut request = use_signal(|| None::<Change>);
       let mut sent = use_signal(|| false);
       let result = copies.read();
       let rows = match result.as_ref() {
           None => return rsx! { Waiting { what: "Backup history" } },
           Some(Err(e)) => {
               let body = if e.code == atoll_types::ErrorCode::NotFound {
                   "Set up backups first on the Overview tab.".to_owned()
               } else { failure(e) };
               return rsx! { Trouble { title: "Couldn’t load backups", body,
                   on_retry: move |_| copies.restart() } };
           }
           Some(Ok(rows)) => rows,
       };
       rsx! {
           RefreshNotice { since }
           if since().is_some() {
               Button { label: "Try again", on_press: move |_| copies.restart() }
           }
           if rows.is_empty() { p { "No copies yet. Check again after the first backup." } }
           ul { for row in rows {
               li { key: "{row.id}",
                   if row.unreadable.is_some() { "This copy can’t be read." }
                   else if let Some(at) = when(row.created_at) { "Copy made " Ago { at } }
                   else { "Unknown date" }
               }
           } }
           if sent() {
               p { role: "status", "Backup requested. Check Overview for progress." }
           } else if create {
               Button { id: "history-copy", label: "Back up now", variant: ButtonVariant::Game,
                   disabled: !session.connected() || since().is_some() || request.read().is_some(),
                   on_press: move |_| request.set(Some(Change {
                       op: "backup.create", action: "Request backup".into(),
                       summary: "Atoll will back up this installation on the next scheduled check.".into(),
                       input: json!({}), destructive: false,
                   })) }
               if request.read().is_some() {
                   Save { client, request, on_saved: move |_| { sent.set(true); copies.restart(); } }
               }
           }
       }
   }
   ```

2. The [`use_kept` hook](../../crates/atoll-studio/src/settings/kept.rs) remembers this read while
   the tab is open. Show `Waiting` only on first load. A failed refresh keeps the rows with a
   warning and a retry. Losing access clears them. Change the component’s `key` when its target changes.
3. If [`live::reads`](../../crates/atoll-studio/src/live/reads.rs) has `use_display`, follow
   [Games](../../crates/atoll-studio/src/games.rs) for lists that can show a recent answer on return.
   Pass `move || session.query("game.list", json!({}))` and the matching loader. Include every filter
   in the query. Before editing, check for success, `!rows.pending()` and `rows_delay().is_none()`.
   Always get fresh permissions and plans.

**It worked if Studio says “Backup requested.”** Atoll has queued the work. The copy can still fail.

## Make it easy to find

1. In [workspace/search.rs](../../crates/atoll-studio/src/workspace/search.rs), find `sections`.
   Inside `if backups`, after the **Backups** result, reuse the installation’s backup access check.

   ```rust
   let history = Route::HistorySettings { network: network.map(|id| id.to_string()) };
   commands.push(section("page-backup-history", "Go to", "Backup history",
       "saved copies", Glyph::Clock, history.to_string()));
   ```

2. In `backups_need_access_and_joining_needs_its_page`, check both cases after `let network`.

   ```rust
   let history = |allowed| sections(network, &[], allowed).iter().any(|c| c.label == "Backup history");
   assert!(history(true) && !history(false));
   ```
3. Check [words.rs](../../crates/atoll-studio/src/words.rs) for shared names. Call a generation a “copy”.

**It worked if typing `saved copies` in the find field offers Backup history.**

## Test the address

1. Append these tests to [route_tests/settings/backups.rs](../../crates/atoll-studio/src/route_tests/settings/backups.rs).
   `mount` opens the route in memory. `settle` waits for the page to show the expected state.

   ```rust
   const HISTORY: &str = "/settings/history";
   #[tokio::test]
   async fn backup_history_requests_a_copy() {
       let mut host = Host::new().await;
       host.reach_the_key("copies").await;
       host.reach_the_review().await;
       press(&mut host.dom, "Start backups");
       host.sees("Back up now").await;
       host.dom = mount(&host.owner, HISTORY);
       host.sees("No copies yet").await;
       settle(&mut host.dom, "backup button", |h| ready(h, "history-copy")).await;
       interact(&mut host.dom, "history-copy", None);
       host.sees("What will happen").await;
       let pending = || async {
           host.owner.read::<Value>("backup.status", &json!({})).await.unwrap().output["pending"] == true
       };
       assert!(!pending().await);
       press(&mut host.dom, "Request backup");
       settle(&mut host.dom, "receipt", |h| h.contains("Backup requested.")).await;
       assert!(pending().await);
       host.back_up(&host.folder("copies"));
       open(&host.owner, HISTORY, &["Copy made"]).await;
       host.server.abort();
   }
   #[tokio::test]
   async fn backup_history_denies_a_builder() {
       let tmp = tempfile::tempdir().unwrap();
       let store = Store::open(tmp.path()).unwrap();
       let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
       let id = sample_network(&owner, &store).await;
       let builder = member(&owner, &store, &base, id, "builder").await;
       let mut dom = mount(&builder, &format!("{HISTORY}?network={id}"));
       let html = settle(&mut dom, "access check", |h| h.contains("These settings aren’t available")).await;
       assert!(!html.contains("history-copy"));
       server.abort();
   }
   #[tokio::test]
   async fn backup_history_explains_missing_setup() {
       let host = Host::new().await;
       open(&host.owner, HISTORY, &["Set up backups first", "Try again"]).await;
       host.server.abort();
   }
   ```

2. Format the code, run the route tests, check the browser build and test a reload.

   ```sh
   cargo fmt -p atoll-studio -p atoll
   cargo test --locked -p atoll-studio -- backup_history new_addresses_round_trip backups_need_access
   cargo check --locked --target wasm32-unknown-unknown -p atoll-studio
   cargo test --locked -p atoll --test studio development_directory_and_api_share_a_listener
   ```

**It worked if the five Studio tests, the host test and the WebAssembly check pass.**

## See it in Studio

1. [Build and start Studio](first-change.md). Open **Settings** → **This installation** →
   **Backup history**. Reload. Press Ctrl K or ⌘K and try `saved copies`. Check the selected network.
2. Use Tab and Enter to open **Back up now**. Read **What will happen**. Dismiss with Escape
   and check that focus returns. Then confirm once on the test installation.
3. Check labels and focus rings in light and dark, with reduced motion, at 320 pixels and at 200% text. See the [style guide](../style-guide/README.md).

**It worked if reloading after the next scheduled check shows the time of the new copy.**
