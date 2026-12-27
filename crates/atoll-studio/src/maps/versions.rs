//! A playtest always refers to the same frozen version the builder sees.
use super::*;
use crate::instances::{ChangeDialog, Proposal};
use atoll_ui::{ControlSize, page::CopyField};

#[derive(Deserialize)]
struct Index {
    candidates: BTreeMap<String, Candidate>,
    releases: Vec<String>,
}

#[derive(Deserialize)]
struct Candidate {
    key: Key,
}

#[derive(Clone, PartialEq, Deserialize, serde::Serialize)]
struct Key {
    map: String,
    revision: String,
    candidate: String,
}

impl Key {
    fn matches(&self, selection: &Selection) -> bool {
        self.map == selection.map && self.revision == selection.revision
    }
}

#[derive(Deserialize)]
struct Check {
    key: Key,
    spawns: Vec<String>,
}

#[component]
fn Playtest(candidate: Key) -> Element {
    let session = use_context::<Session>();
    let mut pending = use_signal(|| false);
    let mut result = use_signal(String::new);
    let run = move |_| {
        if *pending.peek() || !session.connected() {
            return;
        }
        let key = candidate.clone();
        pending.set(true);
        result.set(String::new());
        spawn(async move {
            let answer = (session.client)()
                .read::<Check>("map.candidate.playtest", &json!(key))
                .await;
            result.set(match answer {
                Ok(response) if response.output.key == key => {
                    let spawns = format_quantity(response.output.spawns.len(), "spawn", "spawns");
                    format!("The private copy opened. Checked {spawns} and removed the copy.")
                }
                Ok(_) => "The result belongs to a different version. Refresh and try again.".into(),
                Err(error) => failure(session, error),
            });
            pending.set(false);
        });
    };
    rsx! {
        p { class:"ui-caption", "A playtest opens a private copy, checks the spawn points and discards the copy." }
        div { class:"ui-row",
            Button { label:"Playtest", disabled:!session.connected(), on_press:run,
                pending:pending().then(|| "Testing".to_owned()) }
            if !result.read().is_empty() { p { role:"status", "{result}" } }
        }
    }
}

#[component]
fn Publication(selection: Selection, release: String, number: usize) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let mut pending = use_signal(|| false);
    let mut error = use_signal(String::new);
    #[derive(Deserialize)]
    struct Published {
        candidate: Key,
    }
    let open = move |_| {
        if *pending.peek() {
            return;
        }
        let mut next = selection.clone();
        let input = json!({"map":next.map, "release":release});
        pending.set(true);
        spawn(async move {
            match (session.client)()
                .read::<Published>("map.release.get", &input)
                .await
            {
                Ok(r)
                    if r.output.candidate.map == next.map
                        && digest(&r.output.candidate.revision) =>
                {
                    next.revision = r.output.candidate.revision;
                    nav.push(next.route(session.network, None));
                }
                Ok(_) => error.set("This version belongs to a different map.".into()),
                Err(e) => error.set(failure(session, e)),
            }
            pending.set(false);
        });
    };
    rsx! {
        Button { label:"Published version {number}", on_press:open, size:ControlSize::Small,
            pending:pending().then(|| "Opening".to_owned()) }
        if !error.read().is_empty() { p { role:"alert", "{error}" } }
    }
}

#[component]
pub(super) fn Versions(selection: Selection, record: Record, editable: bool) -> Element {
    let session = use_context::<Session>();
    let map = selection.map.clone();
    let mut index = use_resource(move || {
        let map = map.clone();
        async move {
            (session.client)()
                .read::<Index>("map.release.list", &json!({"map":map}))
                .await
                .map(|r| r.output)
                .map_err(|e| failure(session, e))
        }
    });
    let mut review = use_signal(|| None::<Proposal>);
    let data = index.read();
    let versions = match data.as_ref() {
        Some(Ok(index)) => index,
        Some(Err(message)) => {
            return rsx! {
                p { role:"alert", "{message}" }
                Button { label:"Try again", on_press:move |_| index.restart() }
            };
        }
        None => return rsx! { Spinner { label:"Reading versions" } },
    };
    let candidate = versions
        .candidates
        .get(&selection.branch)
        .map(|round| &round.key);
    let target = selection.clone();
    rsx! {
        div { class:"ui-stack map-versions",
            h2 { "Versions and playtest" }
            div { class:"ui-row",
                for (branch, revision) in &record.branches {
                    if branch == &selection.branch && revision == &selection.revision {
                        strong { "{branch} · current version" }
                    } else {
                        Link { to:Selection { map:selection.map.clone(), branch:branch.clone(), revision:revision.clone() }.route(session.network, None),
                            "Open {branch}" }
                    }
                }
            }
            if !versions.releases.is_empty() && allowed(session, "map.release.get") {
                details { class:"ui-disclosure",
                    summary { "Published versions ({versions.releases.len()})" }
                    div { class:"ui-row",
                        for (i, release) in versions.releases.iter().enumerate().rev() {
                            Publication { key:"{release}", selection:selection.clone(), release:release.clone(), number:i+1 }
                        }
                    }
                }
            }
            if let Some(key) = candidate.filter(|key| key.matches(&selection)) {
                if allowed(session, "map.candidate.playtest") {
                    Playtest { key:"{key.candidate}", candidate:key.clone() }
                } else {
                    p { "This version is ready for review." }
                }
            } else if editable && allowed(session, "map.candidate.submit") {
                p { "Submit this version for review before a playtest. This replaces any earlier review of this branch." }
                Button { label:"Submit for review", disabled:!session.connected(), on_press:move |_| {
                    let mut scope = map_scope(session, &record.name);
                    scope.target = format!("{} · {}", record.name, target.branch);
                    review.set(Some(Proposal { title:"Submit for review".into(), operation:"map.candidate.submit",
                        input:target.input(), scope, destructive:false }));
                } }
            }
            details { class:"ui-disclosure",
                summary { "Technical details" }
                CopyField { label:"Map", value:selection.map.clone(), compact:false }
                CopyField { label:"Revision", value:selection.revision.clone(), compact:false }
            }
            if let Some(proposal) = review() {
                ChangeDialog { client:session.client, proposal, connected:session.connected(),
                    on_close:move |_| review.set(None), on_applied:move |_| index.restart() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playtest_cannot_follow_a_moving_branch_or_an_identical_copy() {
        let key = Key {
            map: "one".into(),
            revision: "before".into(),
            candidate: "round".into(),
        };
        let mut view = Selection {
            map: "one".into(),
            branch: "main".into(),
            revision: "before".into(),
        };
        assert!(key.matches(&view));
        view.revision = "after".into();
        assert!(!key.matches(&view));
        view.revision = key.revision.clone();
        view.map = "two".into();
        assert!(!key.matches(&view));
    }
}
