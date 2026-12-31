//! Resolve rights from the checked installation before opening a guest. A
//! step needs them on both sides, from the part that provides it and from
//! every part that names it on the way there.
use super::{
    denied, invalid,
    recipe::{self, Use},
};
use atoll_control::settlement::{Caller, DeliveryRequest};
use atoll_ops::Context;
use atoll_part::{ActivePart, ActiveSet, Contribution, Function, Kind, catalogue};
use atoll_store::{ReadTransaction, Result, WriteTx, parts::SETS};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use std::collections::BTreeSet;

pub(super) fn function<'a>(
    active: &'a ActiveSet,
    uses: &str,
) -> Result<(&'a ActivePart, &'a Contribution, &'a Function)> {
    let (id, name) = uses.rsplit_once('.').ok_or_else(invalid)?;
    let (owner, service) = active.contribution(id).ok_or_else(invalid)?;
    let Kind::Service { functions, .. } = &service.kind else {
        return Err(invalid());
    };
    Ok((owner, service, functions.get(name).ok_or_else(invalid)?))
}

#[derive(Default)]
pub(super) struct Access(BTreeSet<(String, String)>);

impl Access {
    pub(super) fn require(&mut self, owner: &ActivePart, right: &str) -> Result<()> {
        if !owner.grants.contains(right) {
            return Err(denied());
        }
        self.0.insert((owner.manifest.id.clone(), right.to_owned()));
        Ok(())
    }

    pub(super) fn check(
        &self,
        context: &Context,
        tx: &WriteTx,
        network: NetworkId,
        generation: u64,
    ) -> Result<()> {
        if tx
            .get(SETS, &network)?
            .is_none_or(|r| r.value.generation != generation)
        {
            return Err(ApiError::new(ErrorCode::Conflict, "The installed parts changed").into());
        }
        for (part, right) in &self.0 {
            atoll_ops::parts::authorize(context, tx, network, generation, part, right)?;
        }
        Ok(())
    }

    /// The right of a fact, once its own part holds it.
    fn fact<'a>(&mut self, active: &'a ActiveSet, id: &str) -> Result<&'a str> {
        let (provider, _) = active.contribution(id).ok_or_else(invalid)?;
        let fact = provider.documents.facts.get(id).ok_or_else(invalid)?;
        self.require(provider, &fact.right)?;
        Ok(&fact.right)
    }

    fn step(&mut self, active: &ActiveSet, step: &Use, pinned: bool) -> Result<()> {
        let host = catalogue().map_err(|_| invalid())?;
        let callers = step
            .by
            .iter()
            .map(|id| active.part(id).ok_or_else(invalid))
            .collect::<Result<Vec<_>>>()?;
        let mut rights = BTreeSet::new();
        if step.name == "atoll.notify" {
            rights.insert("messages.send");
        } else if active
            .contribution(&step.name)
            .is_some_and(|(_, item)| matches!(item.kind, Kind::Fact {}))
        {
            rights.insert(self.fact(active, &step.name)?);
        } else {
            let (provider, service, f) = function(active, &step.name)?;
            if pinned
                && matches!(&service.kind, Kind::Service { definitions, .. } if !definitions.is_empty())
            {
                rights.insert("content.read");
            }
            for usage in f.facts.values() {
                rights.insert(self.fact(active, &usage.fact)?);
            }
            for effect in &f.effects {
                rights.extend(host.get(effect).ok_or_else(invalid)?.right.as_deref());
            }
            if !f.accounts.is_empty() {
                rights.insert("money.move");
            }
            rights.extend(f.right.as_deref());
            for right in &rights {
                self.require(provider, right)?;
            }
            // Opening what belongs to a part is up to its author.
            let mut callers = callers.iter().map(|part| &part.manifest.id);
            if f.right.is_none()
                && f.private()
                && callers.any(|caller| *caller != provider.manifest.id)
            {
                return Err(denied());
            }
        }
        for caller in callers {
            for right in &rights {
                self.require(caller, right)?;
            }
        }
        Ok(())
    }

    pub(super) fn resolve(active: &ActiveSet, request: &DeliveryRequest) -> Result<Self> {
        let (owner, item) = active.contribution(&request.consumer).ok_or_else(invalid)?;
        let mut access = Self::default();
        let host = catalogue().map_err(|_| invalid())?;
        let steps = match &item.kind {
            Kind::Recipe {} => {
                let on = owner
                    .documents
                    .recipes
                    .get(&item.id)
                    .and_then(|r| r.on.as_ref())
                    .ok_or_else(invalid)?;
                if on.event != request.trigger.kind || on.version != request.trigger.version {
                    return Err(denied());
                }
                if let Some(event) = host.get(&on.event) {
                    if event.version != on.version {
                        return Err(invalid());
                    }
                    access.require(owner, event.right.as_deref().ok_or_else(denied)?)?;
                } else {
                    let (provider, event) = active.contribution(&on.event).ok_or_else(invalid)?;
                    let Kind::Event { right } = &event.kind else {
                        return Err(invalid());
                    };
                    if provider.manifest.id != request.trigger.source {
                        return Err(denied());
                    }
                    access.require(owner, right)?;
                }
                recipe::uses(active, &item.id)?
            }
            Kind::Operation {} => {
                let op = owner
                    .documents
                    .operations
                    .get(&item.id)
                    .ok_or_else(invalid)?;
                if request.trigger.kind != item.id
                    || request.trigger.version != op.version
                    || request.trigger.proof.is_some()
                {
                    return Err(denied());
                }
                access.require(owner, &op.right)?;
                vec![Use {
                    name: op.uses.clone(),
                    by: BTreeSet::from([owner.manifest.id.clone()]),
                }]
            }
            Kind::List { .. } => {
                let list = owner.documents.lists.get(&item.id).ok_or_else(invalid)?;
                if request.trigger.kind != item.id
                    || request.trigger.proof.is_some()
                    || !matches!(request.caller, Caller::Player(_))
                {
                    return Err(denied());
                }
                vec![Use {
                    name: list.uses.clone(),
                    by: BTreeSet::from([owner.manifest.id.clone()]),
                }]
            }
            _ => return Err(invalid()),
        };
        for step in steps {
            access.step(active, &step, request.pins.is_some())?;
        }
        Ok(access)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_control::settlement::{Pins, Trigger};
    use atoll_kraken::RevisionRef;
    use atoll_part::{Checked, check_files};
    use atoll_types::{ContentId, ReleaseId, players::PlayerRef};
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, path::Path};

    const RIGHTS: [&str; 6] = [
        "content.read",
        "interactions.read",
        "messages.send",
        "rewards.settle",
        "events.publish",
        "trail.progress.write",
    ];

    /// The example with a right on the functions that others may use.
    fn quests() -> BTreeMap<String, Vec<u8>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let mut files = atoll_part::read_folder(&path).unwrap();
        files.remove("part.lock");
        let mut header = String::from_utf8(files["part.toml"].clone()).unwrap();
        for name in ["qualify", "turn_in"] {
            let from = format!("        {name}={{");
            let to = format!("{from}right=\"trail.progress.write\",");
            header = header.replacen(&from, &to, 1);
        }
        header = header.replacen("rights = [", "rights = [\"trail.progress.write\",", 1);
        files.insert("part.toml".into(), header.into_bytes());
        files
    }

    fn user(id: &str, extra: &str, recipe: &Value) -> BTreeMap<String, Vec<u8>> {
        let header = format!(
            r#"
format=1
id="demo.{id}"
version="1.0.0"
host="^1"
rights={RIGHTS:?}
require=[{{id="trail.beacon_quests",version="^1"}}]
provide=[{{kind="recipe",id="demo.{id}_steps",file="steps.json"}}]
{extra}
"#
        );
        BTreeMap::from([
            ("part.toml".into(), header.into_bytes()),
            ("steps.json".into(), recipe.to_string().into_bytes()),
        ])
    }

    fn set(folders: Vec<BTreeMap<String, Vec<u8>>>, id: &str, without: &str) -> ActiveSet {
        let mut checked: Vec<Checked> = Vec::new();
        for files in folders {
            let part = check_files(files, &checked, &[], &BTreeMap::new()).unwrap();
            checked.push(part);
        }
        let mut grants: BTreeMap<_, _> = checked
            .iter()
            .map(|part| (part.manifest.id.clone(), part.manifest.rights.clone()))
            .collect();
        grants.get_mut(id).unwrap().remove(without);
        ActiveSet::from_checked(1, checked, &grants, |_| None).unwrap()
    }

    #[test]
    fn a_step_of_another_part_needs_the_rights_of_everyone_who_names_it() {
        let redeem = json!({
            "version":1,"on":{"event":"atoll.interaction.accepted","version":1,"word":"turn_in"},
            "inputs":{"event":"atoll.delivery"},"outputs":{},
            "steps":[{"id":"redeem","uses":"trail.quests.turn_in"},{"id":"win","uses":"trail.qualify"}],
            "connections":[
                {"id":"first","from":"input.event","to":"redeem.event"},
                {"id":"second","from":"input.event","to":"win.event"}
            ]
        });
        let request = DeliveryRequest {
            network: NetworkId::generate(),
            generation: 1,
            consumer: "demo.shop_steps".into(),
            trigger: Trigger {
                id: "click".into(),
                kind: "atoll.interaction.accepted".into(),
                version: 1,
                source: "test".into(),
                occurred_at: 1,
                proof: None,
                body: json!({}),
            },
            caller: Caller::Player(PlayerRef::generate()),
            subject: Some(PlayerRef::generate()),
            pins: Some(Pins {
                release: ReleaseId::generate(),
                root: RevisionRef {
                    id: ContentId::generate(),
                    revision: 1,
                },
                family: "trail.quest".into(),
            }),
            arguments: json!({}),
        };
        let shop = || vec![quests(), user("shop", "", &redeem)];
        let open = Access::resolve(&set(shop(), "demo.shop", "none"), &request).unwrap();
        for part in ["demo.shop", "trail.beacon_quests"] {
            for right in RIGHTS
                .into_iter()
                .filter(|name| *name != "interactions.read")
            {
                assert!(
                    open.0.contains(&(part.into(), right.into())),
                    "{part} {right}"
                );
                assert!(Access::resolve(&set(shop(), part, right), &request).is_err());
            }
        }
    }

    #[test]
    fn whoever_fills_a_step_answers_for_it_in_place_of_its_author() {
        let win = json!({
            "version":1,"inputs":{"event":"atoll.delivery"},"outputs":{"eligible":"atoll.boolean"},
            "steps":[{"id":"ask","uses":"trail.qualify"}],
            "connections":[
                {"id":"in","from":"input.event","to":"ask.event"},
                {"id":"out","from":"ask.eligible","to":"output.eligible"}
            ]
        });
        let replace = r#"replace=[{recipe="trail.advance",step="win",with="demo.rules_steps"}]"#;
        let active = set(
            vec![quests(), user("rules", replace, &win)],
            "demo.rules",
            "none",
        );
        let uses = recipe::uses(&active, "trail.advance").unwrap();
        let by = uses
            .into_iter()
            .map(|step| (step.name, step.by.into_iter().collect::<Vec<_>>()))
            .collect::<BTreeMap<_, _>>();
        let (owner, rules) = ("trail.beacon_quests", "demo.rules");
        assert_eq!(by["trail.quests.qualify"], [rules, owner]);
        assert_eq!(by["trail.quests.advance"], [owner]);
    }

    // The shop runs a recipe of the quests. The rules put a message into it.
    #[test]
    fn whoever_uses_a_recipe_answers_for_a_step_that_somebody_else_fills() {
        let ask = json!({
            "version":1,"on":{"event":"atoll.interaction.accepted","version":1,"word":"turn_in"},
            "inputs":{"event":"atoll.delivery"},"outputs":{},
            "steps":[{"id":"win","uses":"trail.qualify"}],
            "connections":[{"id":"in","from":"input.event","to":"win.event"}]
        });
        let tell = json!({
            "version":1,"inputs":{"event":"atoll.delivery"},"outputs":{"eligible":"atoll.boolean"},
            "steps":[
                {"id":"ask","uses":"trail.quests.qualify"},
                {"id":"tell","uses":"atoll.notify","constants":{"message":"hello"}}
            ],
            "connections":[
                {"id":"in","from":"input.event","to":"ask.event"},
                {"id":"out","from":"ask.eligible","to":"output.eligible"}
            ]
        });
        let replace =
            r#"replace=[{recipe="trail.qualify",step="map_win",with="demo.rules_steps"}]"#;
        let folders = || {
            vec![
                quests(),
                user("rules", replace, &tell),
                user("shop", "", &ask),
            ]
        };
        let active = set(folders(), "demo.shop", "none");
        let uses = recipe::uses(&active, "demo.shop_steps").unwrap();
        for step in &uses {
            let by: Vec<_> = step.by.iter().map(String::as_str).collect();
            assert_eq!(by, ["demo.rules", "demo.shop"], "{}", step.name);
        }
        assert_eq!(uses.len(), 2);
        let access = |without| {
            let active = set(folders(), "demo.shop", without);
            let step = uses.iter().find(|step| step.name == "atoll.notify");
            Access::default().step(&active, step.unwrap(), false)
        };
        access("none").unwrap();
        assert!(access("messages.send").is_err());
    }
}
