//! Draft ownership includes the exact delegation. Let staff revise a proposal
//! by creating a new attributed draft under their own identity.

use std::collections::{BTreeMap, BTreeSet};

use atoll_ui::Button;
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, View, diagnostic, text};

fn unchanged(before: &Value, after: &Value) -> bool {
    [
        "environment",
        "draft_id",
        "candidate",
        "edit_version",
        "status",
    ]
    .iter()
    .all(|key| before[*key] == after[*key])
}

// New IDs are assigned on apply. Stage their targets first, rewriting only
// typed edges. Strings mentioning an ID in prose must survive untouched.
fn ordered(mut rows: Vec<Value>) -> Result<Vec<Value>, String> {
    let mut pending = rows
        .iter()
        .filter(|row| row["parent"].is_null() && row["tombstone"] != true)
        .map(|row| text(row, "id").to_owned())
        .collect::<BTreeSet<_>>();
    let mut result = Vec::new();
    while !rows.is_empty() {
        let index = rows
            .iter()
            .position(|row| {
                row["dependencies"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .all(|edge| !pending.contains(text(edge, "id")))
            })
            .ok_or(
                "New entries refer to each other. Resolve the cycle in the original proposal.",
            )?;
        let row = rows.remove(index);
        pending.remove(text(&row, "id"));
        result.push(row);
    }
    Ok(result)
}

fn remap(row: &Value, assigned: &BTreeMap<String, String>) -> Result<Value, String> {
    let mut payload = row["payload"].clone();
    for edge in row["dependencies"].as_array().into_iter().flatten() {
        if let Some(new_id) = assigned.get(text(edge, "id")) {
            let field = payload
                .pointer_mut(text(edge, "path"))
                .filter(|field| **field == edge["id"])
                .ok_or("An entry reference changed. Refresh the proposal.")?;
            *field = json!(new_id);
        }
    }
    Ok(payload)
}

async fn read_source(cms: Cms, draft: &Value, changes: &[Value]) -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    for change in changes {
        let row = if change["tombstone"] == true {
            // A submitted tombstone has no draft.entry. Its summary still
            // identifies the exact authoring revision it would supersede.
            let mut row = change.clone();
            row["parent"] = json!(
                change["revision"]
                    .as_u64()
                    .and_then(|v| v.checked_sub(1))
                    .ok_or("Cannot identify the revision to retire.")?
            );
            row
        } else {
            cms.read(
                "draft.entry",
                json!({"draft_id":draft["draft_id"],"id":change["id"]}),
            )
            .await
            .map_err(|e| diagnostic(&e))?
        };
        if row["digest"] != change["digest"] || row["key"] != change["key"] {
            return Err("The proposal changed. Refresh before making a copy.".into());
        }
        if !row["parent"].is_null() {
            let head = cms
                .read("entry.get", json!({"id":row["id"]}))
                .await
                .map_err(|e| diagnostic(&e))?;
            if row["parent"] != head["revision"] || head["tombstone"] == true {
                return Err(
                    "An entry advanced. Resolve the conflict in a fresh draft before copying."
                        .into(),
                );
            }
        }
        rows.push(row);
    }
    let latest = cms
        .read("draft.get", json!({"draft_id":draft["draft_id"]}))
        .await
        .map_err(|e| diagnostic(&e))?;
    if !unchanged(draft, &latest) {
        return Err("The proposal changed. Refresh before making a copy.".into());
    }
    ordered(rows)
}

// Compare the source seen by the registry while planning. A read before the
// plan can race another author, while apply rechecks the plan atomically.
async fn stage(cms: Cms, op: &str, input: Value, row: &Value) -> Result<Value, String> {
    let plan = cms
        .plan(op, input.clone())
        .await
        .map_err(|e| diagnostic(&e))?;
    if plan.impact.changes["source"]["revision"] != row["parent"] {
        return Err("The entry changed during copying. Inspect the new revision.".into());
    }
    cms.save(op, input, plan).await.map_err(|e| diagnostic(&e))
}

async fn apply_rows(cms: Cms, mut copy: Value, rows: Vec<Value>) -> Result<(), String> {
    let mut assigned = BTreeMap::new();
    for row in rows {
        let mut input =
            json!({"draft_id":copy["draft_id"],"expected":copy["edit_version"],"id":row["id"]});
        let op = if row["tombstone"] == true {
            "draft.tombstone"
        } else if row["parent"].is_null() {
            input = json!({"draft_id":copy["draft_id"], "expected":copy["edit_version"],
                "schema":row["schema"], "version":row["schema_version"], "key":row["key"],
                "payload":remap(&row,&assigned)?});
            "draft.add"
        } else {
            let old = cms
                .read(
                    "entry.get",
                    json!({"id":row["id"], "revision":row["parent"]}),
                )
                .await
                .map_err(|e| diagnostic(&e))?;
            if old["key"] != row["key"] {
                let mut rename = input.clone();
                rename["key"] = row["key"].clone();
                copy = stage(cms, "draft.rename", rename, &row).await?;
                input["expected"] = copy["edit_version"].clone();
            }
            input["edits"] = json!([{"path":"", "value":remap(&row, &assigned)?}]);
            "draft.patch"
        };
        copy = stage(cms, op, input, &row).await?;
        if op == "draft.add" {
            assigned.insert(
                text(&row, "id").to_owned(),
                text(&copy, "entry_id").to_owned(),
            );
        }
    }
    Ok(())
}

#[component]
pub(super) fn CopyProposal(draft: Value, changes: Vec<Value>) -> Element {
    let cms = use_context::<Cms>();
    let mut pending = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut partial = use_signal(String::new);
    let copy = move |_| {
        if pending() || !cms.connected() {
            return;
        }
        pending.set(true);
        error.set(String::new());
        let draft = draft.clone();
        let changes = changes.clone();
        spawn(async move {
            let result = async {
                let rows = read_source(cms, &draft, &changes).await?;
                let source = text(&draft, "draft_id");
                let name = text(&draft, "name");
                let name = &name[..name.floor_char_boundary(120)];
                let input = json!({"environment":draft["environment"], "name":format!("Copy of {name}"),
                    "brief":{"source":format!("Delegated proposal {source} at edit {}",draft["edit_version"])}});
                let copy = cms.write("draft.create", input).await.map_err(|e| diagnostic(&e))?;
                partial.set(text(&copy, "draft_id").to_owned());
                apply_rows(cms, copy, rows).await
            }.await;
            pending.set(false);
            match result {
                Ok(()) => cms.go(View::Review { draft: partial() }),
                Err(message) => error.set(message),
            }
        });
    };
    rsx! {
        div { class: "kr-stack",
            p { "Make a copy to edit these changes yourself. It will need its own checks and approvals." }
            if partial.read().is_empty() || pending() {
                Button { label: "Edit a personal copy", pending: pending().then(|| "Copying changes…".to_owned()),
                    disabled: !cms.connected(), on_press: copy }
            } else {
                p { "The copy is incomplete. Check what was saved before continuing." }
                Button { label: "Open partial copy", on_press: move |_| cms.go(View::Review { draft: partial() }) }
            }
            if !error.read().is_empty() { p { class: "ui-field-error", role: "alert", "{error}" } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_proposal_rewrites_only_typed_references_in_dependency_order() {
        let rows = ordered(vec![
            json!({"id":"first", "payload":{"text":"second", "link":"second"},
                "dependencies":[{"id":"second","path":"/link"}]}),
            json!({"id":"second","payload":{}}),
        ])
        .unwrap();
        assert_eq!(rows[0]["id"], "second");
        let ids = BTreeMap::from([("second".into(), "fresh".into())]);
        assert_eq!(
            remap(&rows[1], &ids).unwrap(),
            json!({"text":"second","link":"fresh"})
        );
        assert!(ordered(vec![json!({"id":"loop","dependencies":[{"id":"loop"}]})]).is_err());
    }
}
