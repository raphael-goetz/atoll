//! The page and the chain behind its button, against a real API and store.
#![cfg(test)]

mod chain;
mod drawing;

use std::rc::Rc;

use atoll_api::Limits;
use atoll_client::Client;
use atoll_store::Store;
use atoll_types::{NetworkId, Scope};
use dioxus::prelude::*;
use dioxus_history::{History, MemoryHistory};
use serde_json::{Value, json};

use super::{entry::Published, publish};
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
    assert!(!html.contains("joining-publish"));
    interact(&mut dom, "joining-change", None);
    interact(&mut dom, "joining-name", Some("Harbor <3"));
    interact(&mut dom, "joining-second", Some("Come in"));
    let html = dioxus::ssr::render(&dom);
    let figure = html.split("<figure").nth(1).unwrap();
    let figure = figure.split("</figure>").next().unwrap();
    assert!(figure.contains("Harbor &#60;3") || figure.contains("Harbor &lt;3"));
    assert!(figure.contains("Come in"));
    assert!(html.contains("Show it to players"));
    interact(&mut dom, "joining-publish", None);
    settle(&mut dom, "the published entry", |html| {
        html.contains("Published. Players see it as soon as the network runs.")
            && html.contains("joining-change")
            && html.contains("Come in")
    })
    .await;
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
        html.contains("joining-change")
    })
    .await;
    // The default language of the entry, with its colour and its places.
    assert!(html.contains("Hafen") && html.contains("--chat-gold"));
    assert!(html.contains("0/300") && html.contains(" da"));
    interact(&mut dom, "joining-change", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("These lines use colours or languages."));
    assert!(html.contains("Change them in Content") && html.contains("screen=entry"));
    assert!(html.contains("joining-picture"));
    assert!(!html.contains("joining-name") && !html.contains("joining-second"));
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
    assert!(!html.contains("joining-change") && !html.contains("Change</"));
}

#[tokio::test]
async fn somebody_who_may_not_publish_asks_for_approval() {
    let bench = Bench::new().await;
    let developer = bench.role("developer").await;
    let mut dom = bench.page(&developer);
    settle(&mut dom, "the button of a new network", |html| {
        html.contains("joining-change")
    })
    .await;
    interact(&mut dom, "joining-change", None);
    interact(&mut dom, "joining-name", Some("Harbor"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Ask for approval") && !html.contains("Show it to players"));
    interact(&mut dom, "joining-publish", None);
    let html = settle(&mut dom, "the way to the review", |html| {
        html.contains("Sent for approval.") && html.contains("joining-review")
    })
    .await;
    let drafts = bench.open_drafts().await;
    assert_eq!(drafts.len(), 1);
    let review = format!("draft={}", drafts[0]["draft_id"].as_str().unwrap());
    assert!(html.contains("screen=review") && html.contains(&review));
    assert_eq!(bench.now().await.generation, 0);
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
    assert!(html.contains("Atoll") && !html.contains("joining-change"));
    // The owner may install them, and the button does it on the way.
    let mut dom = bench.page(&bench.owner);
    settle(&mut dom, "the button of the owner", |html| {
        html.contains("joining-change")
    })
    .await;
    interact(&mut dom, "joining-change", None);
    interact(&mut dom, "joining-name", Some("Harbor"));
    interact(&mut dom, "joining-publish", None);
    settle(&mut dom, "the published name", |html| {
        html.contains("Published. Players see it")
    })
    .await;
    assert_eq!(bench.now().await.text().unwrap()[0], "Harbor");
}

#[tokio::test]
async fn an_open_draft_of_somebody_else_is_named_and_stays() {
    let bench = Bench::new().await;
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    let id = bench.now().await.list.unwrap().id;
    let draft = bench.draft("Autumn").await;
    let input = json!({"draft_id":draft,"expected":0,"id":id,
        "edits":[{"path":"/refresh_ticks","value":200}]});
    change(&bench.client(), "kraken.draft.patch", input).await;
    let mut dom = bench.page(&bench.owner);
    let html = settle(&mut dom, "the open draft", |html| {
        html.contains("An open draft also changes this entry.")
    })
    .await;
    assert!(html.contains(&format!("draft={draft}")));
}
