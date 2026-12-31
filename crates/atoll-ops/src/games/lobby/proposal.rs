//! An editable draft wins over the authored head, which wins over the
//! template. When the destination or map changes, update only references
//! which still have their generated values.

use std::collections::BTreeSet;

use atoll_kraken::canonical_json;

use super::*;

const DRAFTS: Table<(NetworkId, TemplateId), Saved> = Table::new("ops.lobby_drafts", 1);

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Links {
    pub(super) route: String,
    pub(super) destination: GroupId,
    pub(super) world: BlobId,
    // Older drafts offered the gate only on the opening screen.
    #[serde(default)]
    pub(super) answer_buttons: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    // The original record held only the draft ID. Treat its contents as
    // authored until we have a known generated value to compare against.
    Legacy(DraftId),
    Proposal {
        draft: DraftId,
        published: Option<Links>,
        generated: Links,
    },
}

#[derive(Default, Eq, PartialEq, Serialize)]
pub(super) struct History {
    previous: Option<DraftId>,
    pub(super) editing: Option<DraftId>,
    published: Option<Links>,
    generated: Option<Links>,
}

impl History {
    pub(super) fn load(
        ctx: &Context,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        network: NetworkId,
        template: TemplateId,
    ) -> Result<Self, ApiError> {
        let Some(row) = tx.get(DRAFTS, &(network, template))? else {
            return Ok(Self::default());
        };
        let (id, mut published, mut generated) = match row.value {
            Saved::Legacy(id) => (id, None, None),
            Saved::Proposal {
                draft,
                published,
                generated,
            } => (draft, published, Some(generated)),
        };
        let draft = cms.draft(id)?;
        let mut editing = None;
        match draft.status {
            DraftStatus::Published(_) => published.clone_from(&generated),
            DraftStatus::Discarded => generated.clone_from(&published),
            DraftStatus::Editing => {
                let actor = kraken::actor(ctx)?;
                if draft.author != actor.account || draft.agent != actor.agent {
                    return Err(conflict(
                        "Ask the author to finish the current lobby draft first",
                    ));
                }
                editing = Some(id);
            }
            _ => return Err(conflict("Finish the current lobby review first")),
        }
        Ok(Self {
            previous: Some(id),
            editing,
            published,
            generated,
        })
    }
}

pub(super) struct Proposal {
    // Always just the generated route, even when the owner has added others.
    pub(super) gate: RevisionMetadata,
    pub(super) edited_gate: bool,
    pub(super) changes: BTreeMap<ContentId, (RevisionMetadata, Value)>,
    pub(super) previous: BTreeMap<String, (u64, BlobId)>,
    pub(super) differences: BTreeMap<String, BTreeSet<String>>,
}

fn normalized(value: &Value) -> Result<Value, ApiError> {
    let bytes = canonical_json(value).map_err(atoll_store::Error::from)?;
    Ok(serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?)
}

// Keep the plan bounded to top-level field names. In particular, do not
// copy the author's dialogue or translations into the operation history.
fn differences(actual: &Value, generated: &Value) -> BTreeSet<String> {
    fn keys(value: &Value) -> impl Iterator<Item = &String> {
        value.as_object().into_iter().flat_map(|map| map.keys())
    }
    keys(actual)
        .chain(keys(generated))
        .filter(|key| actual.get(key.as_str()) != generated.get(key.as_str()))
        .cloned()
        .collect()
}

fn refresh_dialogue(payload: &mut Value, generated: &Value, old: &Links) {
    let Some(nodes) = payload.get_mut("dialogue").and_then(Value::as_array_mut) else {
        return;
    };
    let Some(template) = generated["dialogue"].as_array() else {
        return;
    };
    let gate = &template[0]["choices"][0]["action"];
    let mut previous = gate.clone();
    previous["route"] = json!(old.route);

    // Upgrade only a verbatim copy of the old dialogue, and only once.
    // A creator may have removed the buttons on purpose since then.
    if !old.answer_buttons {
        let mut legacy = template.clone();
        legacy[0]["choices"][0]["action"] = previous.clone();
        for node in legacy.iter_mut().skip(1).filter_map(Value::as_object_mut) {
            node.remove("choices");
        }
        if *nodes == legacy {
            nodes.clone_from(template);
            return;
        }
    }

    // Every copy of the gate must follow a new map, including a reply
    // which the author moved or translated.
    for choice in nodes
        .iter_mut()
        .filter_map(|node| node.get_mut("choices")?.as_array_mut())
        .flatten()
    {
        if choice["action"] == previous {
            choice["action"] = gate.clone();
        }
    }
}

impl Staged {
    pub(super) fn remember(&self, tx: &mut WriteTx, draft: DraftId) -> Result<(), ApiError> {
        let saved = Saved::Proposal {
            draft,
            published: self.target.history.published.clone(),
            generated: self.links.clone(),
        };
        tx.put(
            DRAFTS,
            &(self.target.network, self.target.template),
            &saved,
            None,
        )?;
        Ok(())
    }

    fn refresh(&self, entry: &Entry, payload: &mut Value) {
        let next = &self.links;
        let prior = self.target.history.generated.as_ref();
        if entry.id == self.settings {
            if let Some(routes) = payload.get_mut("routes").and_then(Value::as_object_mut) {
                if let Some(old) = prior
                    && old != next
                    && routes.get(&old.route) == Some(&json!(old.destination))
                    && (old.route == next.route || !routes.contains_key(&next.route))
                {
                    routes.remove(&old.route);
                }
                routes
                    .entry(next.route.clone())
                    .or_insert_with(|| json!(next.destination));
            }
            return;
        }
        let Some(old) = prior.filter(|old| *old != next) else {
            return;
        };
        refresh_dialogue(payload, &entry.payload, old);
        if let Some(route) = payload.pointer_mut("/destination/route")
            && route.as_str() == Some(old.route.as_str())
            && entry.payload.pointer("/destination/route").is_some()
        {
            *route = json!(next.route);
        }
        if let Some(world) = payload.pointer_mut("/starts/map_revision")
            && *world == json!(old.world)
            && entry.payload.pointer("/starts/map_revision").is_some()
        {
            *world = json!(next.world);
        }
    }

    pub(super) fn propose(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        cms: &Kraken,
        batch: &DraftBatch,
    ) -> Result<Proposal, ApiError> {
        let mut changes = BTreeMap::new();
        let mut previous = BTreeMap::new();
        let mut differing = BTreeMap::new();
        let mut gate = None;
        let mut edited_gate = false;
        let mut overlay = batch.pending().clone();
        for entry in &self.entries {
            let preview = |version, payload: &Value| {
                batch.preview_builtin(
                    tx,
                    cms,
                    entry.id,
                    entry.key.clone(),
                    (entry.schema, version),
                    payload,
                )
            };
            if entry.id == self.settings {
                gate = Some(preview(entry.version, &entry.payload)?);
            }
            let existing = match batch.pending().get(&entry.id) {
                Some(row) => Some(row.clone()),
                None => batch.lookup(tx, &entry.key)?,
            };
            let (version, payload) = if let Some(row) = existing {
                if row.tombstone
                    || row.id != entry.id
                    || row.key != entry.key
                    || row.schema != entry.schema
                {
                    return Err(conflict(format!(
                        "The lobby key {} belongs to another or retired entry",
                        entry.key
                    )));
                }
                previous.insert(row.key.to_string(), (row.revision, row.digest));
                let bytes = store
                    .blobs()
                    .get(row.digest)
                    .map_err(atoll_store::Error::from)?;
                let saved: Value =
                    serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?;
                let mut payload = saved.clone();
                self.refresh(entry, &mut payload);
                if entry.id == self.settings {
                    let route = self.links.route.as_str();
                    edited_gate = payload["routes"][route] != entry.payload["routes"][route];
                }
                let fields = differences(&payload, &normalized(&entry.payload)?);
                if !fields.is_empty() {
                    differing.insert(row.key.to_string(), fields);
                }
                if payload == saved {
                    continue;
                }
                (row.schema_version, payload)
            } else {
                (entry.version, entry.payload.clone())
            };
            let row = preview(version, &payload)?;
            overlay.insert(entry.id, row.clone());
            changes.insert(entry.id, (row, payload));
        }
        for (row, _) in changes.values() {
            batch.check(tx, row, &overlay)?;
        }
        Ok(Proposal {
            gate: gate.ok_or_else(|| conflict("Missing lobby settings"))?,
            edited_gate,
            changes,
            previous,
            differences: differing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_gate_reaches_every_answer_without_replacing_authored_choices() {
        let mut old: Links = serde_json::from_value(json!({
            "route":"old", "destination":GroupId::generate(), "world":BlobId::digest(b"map")
        }))
        .unwrap();
        let network = ContentId::generate();
        let gate =
            |route: &str| json!({"action":{"kind":"transfer","network":network,"route":route}});
        let mut saved = json!({"dialogue":[
            {"id":"welcome","choices":[gate("old")]}, {"id":"help","text":"Listen."}
        ]});
        let template = json!({"dialogue":[
            {"id":"welcome","choices":[gate("new")]},
            {"id":"help","text":"Listen.","choices":[gate("new"),{"next":"welcome"}]}
        ]});
        let mut edited = saved.clone();
        edited["dialogue"][1]["text"] = json!("Run.");
        refresh_dialogue(&mut edited, &template, &old);
        assert_eq!(edited["dialogue"][1], json!({"id":"help","text":"Run."}));
        let mut removed = saved.clone();
        refresh_dialogue(&mut saved, &template, &old);
        assert_eq!(saved, template);

        old.answer_buttons = true;
        refresh_dialogue(&mut removed, &template, &old);
        assert!(removed["dialogue"][1].get("choices").is_none());
        saved["dialogue"][0]["choices"] = json!([gate("old")]);
        saved["dialogue"][1]["choices"] = json!([gate("other"), gate("old")]);
        refresh_dialogue(&mut saved, &template, &old);
        assert_eq!(saved["dialogue"][0]["choices"][0], gate("new"));
        assert_eq!(
            saved["dialogue"][1]["choices"],
            json!([gate("other"), gate("new")])
        );
    }
}
