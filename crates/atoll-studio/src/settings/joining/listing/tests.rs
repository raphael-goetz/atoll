//! The page and the chain behind its button, against a real API and store.
#![cfg(test)]

mod chain;
mod drawing;
mod servers;

use std::rc::Rc;

use atoll_api::Limits;
use atoll_client::Client;
use atoll_store::Store;
use atoll_types::{NetworkId, Scope};
use dioxus::prelude::*;
use dioxus_history::{History, MemoryHistory};
use serde_json::{Value, json};

use super::{
    entry::Published,
    publish::{self, Done, Order},
};
use crate::{
    App,
    route_tests::{change, interact, member, sample_network, serve_raw, settle},
};

struct Bench {
    _data: tempfile::TempDir,
    store: Store,
    owner: Client,
    base: String,
    token: String,
    network: NetworkId,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Bench {
    /// A network without the content types.
    async fn empty() -> Self {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(data.path()).unwrap();
        let limits = Limits {
            requests_per_minute: 6000,
            ..Limits::default()
        };
        let (owner, server, base, token) = serve_raw(&store, limits).await;
        let network = sample_network(&owner, &store).await;
        Self {
            _data: data,
            store,
            owner,
            base,
            token,
            network,
            server,
        }
    }

    /// A network with the content types, and with room for servers.
    async fn room() -> Self {
        let mut bench = Self::empty().await;
        let input = json!({"name":"give","budget":{"cpu_millis":8000,"memory_mib":8192}});
        let network = change(&bench.owner, "network.create", input).await;
        bench.network = serde_json::from_value(network["id"].clone()).unwrap();
        change(&bench.client(), "kraken.schema.install_builtins", json!({})).await;
        bench
    }

    async fn new() -> Self {
        let bench = Self::empty().await;
        let client = bench.client();
        change(&client, "kraken.schema.install_builtins", json!({})).await;
        bench
    }

    fn client(&self) -> Client {
        self.owner.clone().with_scope(Scope::Network(self.network))
    }

    async fn role(&self, role: &str) -> Client {
        member(&self.owner, &self.store, &self.base, self.network, role).await
    }

    async fn now(&self) -> Published {
        publish::published(&self.client()).await.unwrap()
    }

    /// Everything open, by name.
    async fn open_drafts(&self) -> Vec<Value> {
        publish::drafts(&self.client()).await.unwrap()
    }

    async fn draft(&self, name: &str) -> String {
        let input = json!({"environment":"dev","name":name});
        let draft = change(&self.client(), "kraken.draft.create", input).await;
        draft["draft_id"].as_str().unwrap().into()
    }

    /// Save another colour the way the content editor does.
    async fn recolour(&self, name: &str, id: &str) -> String {
        let draft = self.draft(name).await;
        let input = json!({"draft_id":draft,"expected":0,"id":id,"edits":[
            {"path":"/normal/lines/0/packaged","value":"<color:red>Harbor</color>"}]});
        change(&self.client(), "kraken.draft.patch", input).await;
        draft
    }

    async fn release(&self, draft: &str, version: &Value) {
        let input = json!({"draft_id":draft,"expected":version});
        let review = change(&self.client(), "kraken.review.request", input).await;
        let input = json!({"draft_id":draft,"candidate":review["candidate"]});
        change(&self.client(), "kraken.release.publish", input).await;
    }

    /// Publish a new entry the way the content editor does.
    async fn publish(&self, key: &str, schema: &str, payload: &Value) {
        let draft = self.draft("Setup").await;
        let input = json!({"draft_id":draft,"expected":0,"key":key,
            "schema":schema,"version":1,"payload":payload});
        let saved = change(&self.client(), "kraken.draft.add", input).await;
        self.release(&draft, &saved["edit_version"]).await;
    }

    fn page(&self, client: &Client) -> VirtualDom {
        let path = format!("/settings/joining?network={}", self.network);
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        dom
    }
}

fn line(text: &str) -> Value {
    json!({"translations":{},"packaged":text})
}

/// An entry with everything that the form does not show.
fn rich() -> Value {
    let text = |en: &str, de: &str| json!({"translations":{"en":en,"de":de},"packaged":en});
    json!({
        "locales":{"network_default":"de","required":["de","en"],"fallbacks":{"fr":"en"}},
        "refresh_ticks":100,
        "normal":{
            "lines":[text("<color:gold>Harbor</color>","<color:gold>Hafen</color>"),
                text("<online:int> online","<online:int> da")],
            "players":{"online_binding":"online","display_max":300},
            "version":text("Harbor 2","Hafen 2")
        },
        "maintenance":{
            "lines":[text("Back soon","Bald zurück"),text("","")],
            "version":text("Closed","Zu")
        }
    })
}

#[tokio::test]
async fn a_new_network_gets_a_name_and_a_second_line_with_one_button() {
    let bench = Bench::new().await;
    let mut dom = bench.page(&bench.owner);
    let html = settle(&mut dom, "what players see without an entry", |html| {
        html.contains("Add a name and a picture")
    })
    .await;
    assert!(html.contains("In the server list") && html.contains("Atoll"));
    assert!(html.contains("0/20"), "{html}");
    assert!(!html.contains("listing-publish"));
    interact(&mut dom, "listing-change", None);
    interact(&mut dom, "listing-name", Some("Harbor <3"));
    interact(&mut dom, "listing-second", Some("Come in"));
    let html = dioxus::ssr::render(&dom);
    let figure = html.split("<figure").nth(1).unwrap();
    let figure = figure.split("</figure>").next().unwrap();
    assert!(figure.contains("Harbor &#60;3") || figure.contains("Harbor &lt;3"));
    assert!(figure.contains("Come in"));
    assert!(html.contains("Show it to players"));
    assert!(html.contains("The list then always shows 20 places."));
    interact(&mut dom, "listing-publish", None);
    // The new lines stay from the first moment on.
    let html = settle(&mut dom, "the end of the publication", |html| {
        html.contains("Published. Players see it as soon as the network runs.")
    })
    .await;
    assert!(html.contains("listing-change") && html.contains("Come in"));
    let now = bench.now().await;
    assert_eq!(now.generation, 1);
    let entry = now.list.clone().unwrap();
    assert_eq!(
        now.text().unwrap(),
        ["Harbor <3".to_owned(), "Come in".to_owned()]
    );
    assert_eq!(entry.payload["normal"]["players"]["display_max"], 20);
    assert!(bench.open_drafts().await.is_empty());
}

#[tokio::test]
async fn lines_with_colours_and_languages_lead_to_the_content_editor() {
    let bench = Bench::new().await;
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    let mut dom = bench.page(&bench.owner);
    let html = settle(&mut dom, "the published entry", |html| {
        html.contains("listing-change")
    })
    .await;
    // The default language of the entry, with its colour and its places.
    assert!(html.contains("Hafen") && html.contains("--chat-gold"));
    assert!(html.contains("0/300") && html.contains(" da"));
    interact(&mut dom, "listing-change", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("These lines use colours, languages or live values."));
    assert!(!html.contains("The list then always shows"));
    assert!(html.contains("Change them in Content") && html.contains("screen=entry"));
    assert!(html.contains("listing-picture"));
    assert!(!html.contains("listing-name") && !html.contains("listing-second"));
}

#[tokio::test]
async fn people_without_rights_see_the_entry_and_no_button() {
    let bench = Bench::new().await;
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    let builder = bench.role("builder").await;
    let mut dom = bench.page(&builder);
    let html = settle(&mut dom, "the published entry", |html| {
        html.contains("Hafen")
    })
    .await;
    assert!(!html.contains("listing-change") && !html.contains("Change name"));
}

#[tokio::test]
async fn somebody_who_may_not_publish_asks_for_approval() {
    let bench = Bench::new().await;
    let developer = bench.role("developer").await;
    let mut dom = bench.page(&developer);
    settle(&mut dom, "the button of a new network", |html| {
        html.contains("listing-change")
    })
    .await;
    interact(&mut dom, "listing-change", None);
    interact(&mut dom, "listing-name", Some("Harbor"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Ask for approval") && !html.contains("Show it to players"));
    interact(&mut dom, "listing-publish", None);
    let html = settle(&mut dom, "the way to the review", |html| {
        html.contains("Sent for approval.") && html.contains("listing-review")
    })
    .await;
    let drafts = bench.open_drafts().await;
    assert_eq!(drafts.len(), 1);
    let review = format!("draft={}", drafts[0]["draft_id"].as_str().unwrap());
    assert!(html.contains("screen=review") && html.contains(&review));
    assert_eq!(bench.now().await.generation, 0);
    // The next visit says how it stands, to both sides.
    for (client, words) in [
        (&developer, "Your change waits to be published."),
        (
            &bench.owner,
            "Somebody else’s change waits to be published.",
        ),
    ] {
        let mut dom = bench.page(client);
        let html = settle(&mut dom, words, |html| html.contains(words)).await;
        assert!(html.contains(&review) && !html.contains("not finished"));
    }
}

#[tokio::test]
async fn a_second_request_starts_from_the_one_that_waits() {
    let bench = Bench::new().await;
    let developer = bench.role("developer").await;
    let client = developer.clone().with_scope(Scope::Network(bench.network));
    let asked = Order {
        lines: Some(["Harbor".into(), "Come in".into()]),
        picture: Some(chain::png()),
        seats: 20,
        ..Order::default()
    };
    let done = publish::run(&client, &asked, |_| {}).await;
    assert!(matches!(done, Ok(Done::Sent { .. })), "{done:?}");
    let mut dom = bench.page(&developer);
    settle(&mut dom, "the change that waits", |html| {
        html.contains("Your change waits to be published.")
    })
    .await;
    interact(&mut dom, "listing-change", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("This starts from your last change"));
    assert!(html.contains("Harbor") && html.contains("Come in"));
    interact(&mut dom, "listing-second", Some("Open"));
    interact(&mut dom, "listing-publish", None);
    settle(&mut dom, "the new request", |html| {
        html.contains("Sent for approval.")
    })
    .await;
    // One request is left, and it holds the name, the picture and the line.
    let open = bench.open_drafts().await;
    assert_eq!(open.len(), 1);
    let change = publish::proposed(&client, &open[0], &bench.now().await).await;
    let change = change.unwrap().unwrap();
    assert_eq!(change.lines, Some(["Harbor".into(), "Open".into()]));
    assert!(change.icon.is_some());

    // Without the person knowing, a request that waits is not replaced.
    let blind = Order {
        lines: Some(["Pier".into(), String::new()]),
        ..asked
    };
    let done = publish::run(&client, &blind, |_| {}).await;
    assert!(matches!(done, Ok(Done::Sent { .. })), "{done:?}");
    assert_eq!(bench.open_drafts().await.len(), 2);
}

#[tokio::test]
async fn rich_publication_keeps_unsent_lines_separate() {
    let bench = Bench::new().await;
    let mut dom = bench.page(&bench.owner);
    settle(&mut dom, "form", |html| html.contains("listing-change")).await;
    interact(&mut dom, "listing-change", None);
    interact(&mut dom, "listing-name", Some("Unsent pier"));
    interact(&mut dom, "listing-second", Some("Meet tomorrow"));
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    interact(&mut dom, "listing-publish", None);
    let html = settle(&mut dom, "unsent lines", |html| {
        html.contains("listing-discard-lines")
    })
    .await;
    assert!(html.contains("Unsent pier") && html.contains("Meet tomorrow"));
    assert!(!html.contains("listing-publish"));
    interact(&mut dom, "listing-discard-lines", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("These lines use colours") && !html.contains("Unsent pier"));
    assert_eq!(bench.now().await.list.unwrap().payload, rich());
}

#[tokio::test]
async fn an_open_form_follows_what_was_published_elsewhere() {
    let bench = Bench::new().await;
    let entry = |name: &str| {
        json!({"locales":{"network_default":"en","required":[]},"refresh_ticks":20,
            "normal":{"lines":[line(name),line("Come in")],"version":line(""),
                "players":{"online_binding":"online","display_max":50}}})
    };
    bench
        .publish("hub:list", "atoll.server_list", &entry("Harbor"))
        .await;
    let id = bench.now().await.list.unwrap().id;
    let again = async |name: &str| {
        let draft = bench.draft("Setup").await;
        let input = json!({"draft_id":draft,"expected":0,"id":id,
            "edits":[{"path":"","value":entry(name)}]});
        let saved = change(&bench.client(), "kraken.draft.patch", input).await;
        bench.release(&draft, &saved["edit_version"]).await;
    };
    let mut dom = bench.page(&bench.owner);
    settle(&mut dom, "the entry", |html| {
        html.contains("listing-change")
    })
    .await;
    interact(&mut dom, "listing-change", None);
    interact(&mut dom, "listing-second", Some("Open"));
    again("Pier").await;
    interact(&mut dom, "listing-publish", None);
    let html = settle(&mut dom, "the new name beside the typed line", |html| {
        html.contains("This was changed in the meantime.") && html.contains("Pier")
    })
    .await;
    assert!(html.contains("Open") && !html.contains("Somebody else"));
    // The next press starts from there.
    interact(&mut dom, "listing-publish", None);
    settle(&mut dom, "the publication", |html| {
        html.contains("Published. Players see it")
    })
    .await;
    let text = bench.now().await.text();
    assert_eq!(text, Ok(["Pier".into(), "Open".into()]));
}

#[tokio::test]
async fn a_network_without_the_content_types_says_who_can_help() {
    let bench = Bench::empty().await;
    let developer = bench.role("developer").await;
    let mut dom = bench.page(&developer);
    let html = settle(&mut dom, "why nothing can change", |html| {
        html.contains("This network can’t store a name and a picture yet.")
    })
    .await;
    assert!(html.contains("Atoll") && !html.contains("listing-change"));
    // The owner may install them, and the button does it on the way.
    let mut dom = bench.page(&bench.owner);
    settle(&mut dom, "the button of the owner", |html| {
        html.contains("listing-change")
    })
    .await;
    interact(&mut dom, "listing-change", None);
    interact(&mut dom, "listing-name", Some("Harbor"));
    interact(&mut dom, "listing-publish", None);
    settle(&mut dom, "the published name", |html| {
        html.contains("Published. Players see it")
    })
    .await;
    assert_eq!(bench.now().await.text().unwrap()[0], "Harbor");
}

#[tokio::test]
async fn unpublished_work_in_content_is_named_and_stays() {
    let bench = Bench::new().await;
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    let id = bench.now().await.list.unwrap().id;
    let draft = bench.recolour("Autumn", &id).await;
    let mut dom = bench.page(&bench.owner);
    let html = settle(&mut dom, "the open draft", |html| {
        html.contains("There are unpublished changes to this in Content. They stay there.")
    })
    .await;
    assert!(html.contains(&format!("draft={draft}")));
}
