# Add a page to Studio

You'll add a **Backup history** tab where an owner can see saved copies
and request another one.

**You need** [Rust and a copy of Atoll](first-change.md) with
`wasm32-unknown-unknown`. Work from the repository root. To try the tab,
use an **Owner** account on a test installation with [backups enabled](backups.md).

## Choose a place for the page

1. Check the [screen layouts](../style-guide/screens.md). Use a section
   for related controls or a tab if people need a link to it.
2. Open **Settings → This installation → Kept backups**. Give the list
   its own address. Leave setup and restore instructions in place.

A **route** maps an address to a Dioxus component, a Rust function
that draws the page with `rsx!`. [Workspace](../../crates/atoll-studio/src/workspace.rs)
adds navigation and search. Its `Session` supplies the network, API client
and available operations. Pick controls from [atoll-ui](../style-guide/components.md).

**It worked if the page has one job and at most one raised blue button.**

## Give the tab an address

1. In [main.rs](../../crates/atoll-studio/src/main.rs), add `HistorySettings` to the
   `settings::{…}` import. In `Route`, put these lines after `RetentionSettings`.

   ```rust
   #[route("/settings/history?:network")]
   HistorySettings { network: Option<String> },
   ```

   In `network_field`, add `| Self::HistorySettings { network }` after the
   retention line. In `with_network`, copy that arm and replace both
   `RetentionSettings` names with `HistorySettings` to keep the tab on a network switch.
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
   Append `Section::History` to that arm's tab list too.
4. Add the history branch after retention. Keep it below `!allowed.contains`
   so direct links check access. The existing `create` checks for
   `backup.create`. Only the button needs `backups.run`.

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
   A signal holds a value between renders. Setting `request` opens
   [Save](../../crates/atoll-studio/src/settings/change.rs) to
   [review and apply the change](add-an-operation.md#4-preview-and-save-the-change).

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

2. Follow [`Copies`](../../crates/atoll-studio/src/settings/about/restore.rs)
   and use [`settings::kept::use_kept`](../../crates/atoll-studio/src/settings/kept.rs)
   to keep the last successful list while the tab is open.
   Show `Waiting` on first load. If a refresh fails, show the rows with a
   warning and a retry. Losing access clears the rows.
3. Change the component's `key` when the account or target changes.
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
   Use the [route helpers](test-a-change.md#press-a-button-in-studio) to check what each role sees.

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

1. [Rebuild Studio and restart Atoll](first-change.md#what-to-rebuild). Open **Settings** → **This installation** →
   **Backup history**. Reload. Press Ctrl K or ⌘K and try `saved copies`. Check the selected network.
2. Use Tab and Enter to open **Back up now**. Read **What will happen**. Dismiss with Escape
   and check that focus returns. Then confirm once on the test installation.
3. Check labels and focus rings in light and dark, with reduced motion, at 320 pixels and at 200% text. See the [style guide](../style-guide/README.md).

**It worked if reloading after the next scheduled check shows the time of the new copy.**

## Next

[Add a content type](add-a-content-type.md) with a picker and a preview in Studio.
