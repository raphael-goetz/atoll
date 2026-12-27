//! A version's publisher need not be the author of its changes. Join the
//! network's authorized audit record to the exact committed manifest, never
//! to a draft name, its owner or the order of two independent result sets.

use std::{collections::BTreeMap, rc::Rc};

use super::{
    transfer::{Manifest, Transfer},
    *,
};
use atoll_types::{CallRequest, Cursor, Page};

#[derive(Deserialize, Clone, PartialEq)]
struct Evidence {
    action: String,
    after: String,
    actor: Value,
    at: String,
}

#[derive(Default)]
struct Publications {
    by_manifest: BTreeMap<String, Evidence>,
    next: Option<Cursor>,
}

impl Publications {
    fn append(&mut self, page: Page<Evidence>) {
        self.next = page.next_cursor;
        for row in page.items {
            if row.action == "kraken.release.publish" {
                self.by_manifest.insert(row.after.clone(), row);
            }
        }
    }
}

async fn publications(cms: Cms, cursor: Option<Cursor>) -> Result<Page<Evidence>, ApiError> {
    let request = CallRequest {
        input: json!({"limit":32}),
        cursor,
        ..CallRequest::default()
    };
    let result = (cms.session.client)()
        .invoke::<Page<Evidence>>("kraken.history.audit", &request)
        .await;
    if let Err(error) = &result
        && error.code == ErrorCode::Unauthorized
    {
        cms.session.expired.call(());
    }
    result.map(|response| Page {
        items: response.output.items,
        next_cursor: response.next_cursor,
    })
}

// A release manifest contains metadata with integer numbers only. Sorting all
// keys gives the same compact bytes as the audit writer, even with an ordered
// serde_json map. A missing match leaves attribution unknown.
fn evidence_key(manifest: &mut Value) -> String {
    manifest.sort_all_objects();
    blake3::hash(manifest.to_string().as_bytes())
        .to_hex()
        .to_string()
}

#[derive(Deserialize)]
struct Account {
    id: String,
    display_name: String,
}

type People = BTreeMap<String, String>;

/// Staff accounts belong to the installation. Use the same signed-in client
/// as the frame and make no directory request without its discovered grant.
pub(in crate::kraken) async fn staff_names(
    cms: Cms,
    installation: Option<atoll_client::Client>,
) -> Result<BTreeMap<String, String>, ApiError> {
    let mut names = People::new();
    let Some(client) = installation else {
        return Ok(names);
    };
    let expired = |error: &ApiError| {
        if error.code == ErrorCode::Unauthorized {
            cms.session.expired.call(());
        }
    };
    // Network discovery deliberately omits installation grants. The
    // installation lists operations in name order, so stop at account.list.
    let mut cursor = None;
    loop {
        let page = client
            .discover_page(cursor.as_ref())
            .await
            .inspect_err(expired)?;
        if page.items.iter().any(|op| op.name == "account.list") {
            break;
        }
        if page.next_cursor.is_none()
            || page.next_cursor == cursor
            || page
                .items
                .iter()
                .any(|op| op.name.as_str() > "account.list")
        {
            return Ok(names);
        }
        cursor = page.next_cursor;
    }
    let mut call = CallRequest::default();
    loop {
        let response = client
            .invoke::<Vec<Account>>("account.list", &call)
            .await
            .inspect_err(expired)?;
        for account in response.output {
            names.insert(account.id, account.display_name);
        }
        let Some(next) = response.next_cursor else {
            return Ok(names);
        };
        if call.cursor.as_ref() == Some(&next) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The team changed. Try again.",
            ));
        }
        call.cursor = Some(next);
    }
}

fn publisher(evidence: &Evidence, people: &People) -> String {
    match &evidence.actor {
        actor if actor == "system" => "Published by Atoll".into(),
        actor if actor == "redacted" => "Publisher removed".into(),
        actor => actor["account"]
            .as_str()
            .and_then(|id| people.get(id))
            .map_or_else(
                || "Published by a staff member".into(),
                |name| format!("Published by {name}"),
            ),
    }
}

#[component]
pub(super) fn History(env: Environment, history: Vec<Deployment>) -> Element {
    let cms = use_context::<Cms>();
    let mut limit = use_signal(|| 5usize);
    let mut expanded = use_signal(|| env.active.clone().unwrap_or_default());
    let mut evidence = use_signal(Publications::default);
    let mut audit = use_resource(move || async move {
        if cms.can("history.audit") {
            let cursor = evidence.peek().next.clone();
            let page = publications(cms, cursor).await?;
            evidence.write().append(page);
        }
        Ok::<_, ApiError>(())
    });
    let directory = use_hook(crate::origin_client);
    let mut staff = use_resource(move || {
        let directory = directory.clone();
        async move {
            if cms.can("history.audit") {
                staff_names(cms, directory).await.map(Rc::new)
            } else {
                Ok(Rc::new(People::new()))
            }
        }
    });
    let names = staff
        .read()
        .as_ref()
        .and_then(|s| s.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let audit_failed = matches!(audit.read().as_ref(), Some(Err(_)));
    let more = evidence.read().next.is_some();
    let pending = audit.state().cloned() == UseResourceState::Pending;
    rsx! {
        section { class: "k-stack", aria_label: "Published versions",
            for release in history.iter().take(limit()) {
                for id in [release.release_id.clone()] {
                    article { class: "kr-version kr-stack", key: "{id}",
                        div { class: "ui-row",
                            h2 { "Version {release.generation}" }
                            if env.active.as_ref() == Some(&id) { span { "Current" } }
                            Button { label: if expanded() == id { "Hide options" } else { "View options" },
                                expanded: expanded() == id,
                                on_press: move |_| expanded.set(if expanded() == id { String::new() } else { id.clone() }) }
                        }
                        Version { env: env.clone(), release: release.clone(), evidence, names: names.clone(),
                            expanded: expanded() == release.release_id,
                            parent_retained: release.parent.as_ref().is_some_and(|id| history.iter().any(|other| other.release_id == *id))
                        }
                    }
                }
            }
            if limit() < history.len() {
                Button { label: "Show older versions", on_press: move |_| limit += 5 }
            }
            if audit_failed {
                p { role: "alert", "Could not check who published these versions." }
                Button { label: "Retry publisher details", on_press: move |_| audit.restart() }
            } else if more {
                Button { label: "Look up earlier publishers", variant: ButtonVariant::Quiet,
                    pending: pending.then(|| "Looking up publishers…".to_owned()), on_press: move |_| audit.restart() }
            }
            if matches!(staff.read().as_ref(), Some(Err(_))) {
                p { role: "alert", "Staff names could not be loaded." }
                Button { label: "Retry names", on_press: move |_| staff.restart() }
            }
        }
    }
}

fn totals(release: &Deployment) -> String {
    let contents = if release.entries == 1 {
        "1 entry".into()
    } else {
        format!("{} entries", release.entries)
    };
    if release.parent.is_none() {
        format!("First publication · {contents}")
    } else {
        format!("{contents} · Earlier version no longer available")
    }
}

#[component]
fn Version(
    env: Environment,
    release: Deployment,
    expanded: bool,
    parent_retained: bool,
    evidence: Signal<Publications>,
    names: Rc<People>,
) -> Element {
    let cms = use_context::<Cms>();
    let selected = release.clone();
    let mut result = use_resource(move || {
        let release = selected.clone();
        async move {
            let mut raw = cms
                .read("release.get", json!({"release_id":release.release_id}))
                .await?;
            let key = evidence_key(&mut raw);
            let manifest: Manifest = decode(raw)?;
            if manifest.deployment() != release || manifest.environment != cms.env {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "This version changed. Refresh before continuing.",
                ));
            }
            Ok((Rc::new(manifest), key))
        }
    });
    let view = result.read();
    let (manifest, key) = match view.as_ref() {
        Some(Ok(pair)) => pair,
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", class: "ui-field-error", "{error.message}" }
                Button { label: "Retry this version", on_press: move |_| result.restart() }
            };
        }
        None => return rsx! { p { role: "status", "Loading version…" } },
    };
    let logs = evidence.read();
    let attribution = logs.by_manifest.get(key);
    rsx! {
        if let Some(record) = attribution {
            div { class: "ui-row kr-subtle",
                span { {publisher(record, &names)} }
                Ago { at: record.at.clone() }
            }
        } else {
            p { class: "kr-subtle", "Publisher unavailable" }
        }
        if parent_retained {
            ChangeSummary { release: release.clone(), manifest: manifest.clone() }
        } else {
            p { {totals(&release)} }
            if release.parent.is_none() && release.entries > 0 {
                p { class: "kr-subtle", {manifest.names(None)} }
            }
        }
        if expanded {
            Transfer { env, release, manifest: manifest.clone(),
                publisher: attribution.and_then(|record| record.actor["account"].as_str()).map(str::to_owned) }
        }
    }
}

#[component]
fn ChangeSummary(release: Deployment, manifest: Rc<Manifest>) -> Element {
    let cms = use_context::<Cms>();
    let mut result = use_resource(move || {
        let input = json!({"from":release.parent, "to":{"release":release.release_id}, "limit":32});
        async move { cms.read("release.diff", input).await }
    });
    match result.read().as_ref() {
        Some(Ok(report)) => {
            let summary = &report["summary"];
            let names = manifest.names(Some(&report["items"]));
            rsx! {
                p { {format!("{} added · {} changed · {} removed", summary["added"],summary["changed"],summary["removed"])} }
                if !names.is_empty() { p { class: "kr-subtle", "{names}" } }
            }
        }
        Some(Err(error)) => rsx! {
            p { role: "alert", class: "ui-field-error", "{error.message}" }
            Button { label: "Retry changes", on_press: move |_| result.restart() }
        },
        None => rsx! { p { role: "status", "Comparing with the previous version…" } },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publisher_comes_from_the_exact_publication_and_respects_erasure() {
        let mut raw = json!({"release":"one","content":{"z":3,"a":1}});
        let key = evidence_key(&mut raw);
        assert_eq!(
            key,
            evidence_key(&mut json!({"content":{"a":1,"z":3},"release":"one"}))
        );
        assert_ne!(
            key,
            evidence_key(&mut json!({"content":{"a":1,"z":3},"release":"two"}))
        );
        let record = Evidence {
            action: "kraken.release.publish".into(),
            after: key.clone(),
            actor: json!({"account":"owner"}),
            at: String::new(),
        };
        let mut logs = Publications::default();
        logs.append(Page {
            items: vec![
                record.clone(),
                Evidence {
                    action: "kraken.draft.patch".into(),
                    actor: json!({"account":"editor"}),
                    ..record.clone()
                },
            ],
            next_cursor: None,
        });
        let people = People::from([("owner".into(), "Publisher".into())]);
        assert_eq!(
            publisher(&logs.by_manifest[&key], &people),
            "Published by Publisher"
        );
        assert_eq!(
            publisher(
                &Evidence {
                    actor: json!("redacted"),
                    ..record
                },
                &people
            ),
            "Publisher removed"
        );
    }
}
