//! Resolve the same running copies for giving items, trying models and
//! following delivery. Names are for display. Requests keep their original IDs.

use std::collections::BTreeMap;

use atoll_types::{ApiError, GroupId, NetworkId};
use dioxus::prelude::ReadableExt;
use serde_json::{Value, json};

use crate::{control, words, workspace::Session};

pub(crate) struct Directory {
    pub groups: BTreeMap<String, Value>,
    pub running: Vec<(String, Value)>,
}

impl Directory {
    pub(crate) async fn load(
        session: Session,
        network: NetworkId,
        followed_only: bool,
    ) -> Result<Self, ApiError> {
        let client = (session.client)();
        let scope = json!({"network_id":network});
        let mut groups = control::list::<Value>(&client, "group.list", scope.clone()).await?;
        if followed_only {
            groups.retain(|group| group["content"]["follow"].is_string());
        }
        if groups.is_empty() {
            return Ok(Self {
                groups: BTreeMap::new(),
                running: Vec::new(),
            });
        }
        if session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "game.get")
        {
            let names =
                words::ServerNames::load(&client, groups.iter().filter_map(|g| g["name"].as_str()))
                    .await?;
            for group in &mut groups {
                if let Some(id) = group["id"]
                    .as_str()
                    .and_then(|id| id.parse::<GroupId>().ok())
                    && let Some(name) = group["name"].as_str()
                {
                    group["name"] = json!(names.server(id, name));
                }
            }
        }
        let groups = groups
            .into_iter()
            .filter_map(|g| Some((g["id"].as_str()?.to_owned(), g)))
            .collect();
        let instances = control::list(&client, "instance.list", scope).await?;
        Ok(Self::from_rows(groups, instances))
    }

    fn from_rows(groups: BTreeMap<String, Value>, mut instances: Vec<Value>) -> Self {
        instances.retain(|row| {
            row["intent"] == "run"
                && row["retiring"] != true
                && row["canary"] != true
                && matches!(row["phase"].as_str(), Some("ready" | "allocated"))
        });
        let mut copies = BTreeMap::<String, Vec<String>>::new();
        for row in &instances {
            if let (Some(group), Some(id)) = (row["group_id"].as_str(), row["id"].as_str()) {
                copies.entry(group.into()).or_default().push(id.into());
            }
        }
        let running = instances
            .into_iter()
            .filter_map(|row| {
                let group = row["group_id"].as_str()?;
                let title = groups.get(group)?["name"].as_str()?;
                let name = words::copy_name(
                    title,
                    row["id"].as_str()?,
                    copies.get(group)?.iter().map(String::as_str),
                );
                Some((name, row))
            })
            .collect();
        Self { groups, running }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_running_copies_share_the_server_numbering() {
        let groups = BTreeMap::from([
            ("a".into(), json!({"name":"Ghost House"})),
            ("b".into(), json!({"name":"Lobby"})),
        ]);
        let mut rows = vec![
            json!({"id":"0","group_id":"a","intent":"run","phase":"stopped"}),
            json!({"id":"1","group_id":"a","intent":"run","phase":"ready","canary":true}),
            json!({"id":"2","group_id":"a","intent":"run","phase":"ready","retiring":true}),
            json!({"id":"5","group_id":"a","intent":"run","phase":"allocated"}),
            json!({"id":"6","group_id":"b","intent":"run","phase":"ready"}),
        ];
        let only = Directory::from_rows(groups.clone(), rows.clone());
        assert_eq!(only.running[0].0, "Ghost House");
        rows.push(json!({"id":"3","group_id":"a","intent":"run","phase":"ready"}));
        let several = Directory::from_rows(groups, rows);
        assert_eq!(
            several
                .running
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["Ghost House 2", "Lobby", "Ghost House 1"]
        );
        assert_eq!(several.running[0].1["id"], "5");
    }
}
