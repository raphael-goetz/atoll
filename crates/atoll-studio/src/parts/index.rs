//! Boundary with the network's active set. The directory is deliberately
//! small. Fetch the checked document only for the open page, by generation.
//! Both operations must filter by caller, installation policy and part grants.
use std::collections::BTreeSet;

use atoll_part::page::Area;
use atoll_types::{NetworkId, OperationDescriptor, Risk};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Route, RouteName, instances::read, live, workspace::Session};

pub(super) const LIST: &str = "part.studio.list";
pub(super) const GET: &str = "part.studio.get";

#[derive(Clone, Default, Deserialize)]
pub(crate) struct Index {
    pub generation: u64,
    pub items: Vec<Listing>,
    /// Only for people who write content, like the lists.
    #[serde(default)]
    words: Vec<Word>,
    #[serde(default)]
    lists: Vec<Rows>,
}

/// What a click can send to a part, in the words of that part.
#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Word {
    pub word: String,
    pub label: String,
    /// Type of the entry that the click belongs to.
    pub entry: String,
}

/// A list of a part. Players see rows of their own in it.
#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Rows {
    pub list: String,
    pub title: String,
    /// Chat command without the slash.
    pub command: Option<String>,
    /// Whether players can use the command.
    pub on: bool,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Listing {
    /// Installed part behind this page or recipe.
    pub part: String,
    pub title: String,
    #[serde(flatten)]
    pub target: Target,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Target {
    Page {
        address: String,
        #[serde(default)]
        area: Area,
        /// Operations granted to this page, already filtered by the host.
        operations: BTreeSet<String>,
    },
    Recipe {
        recipe: String,
    },
}

fn segment(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

impl Listing {
    /// Studio's own words above everything that the part wrote.
    pub(super) fn origin(&self) -> String {
        match &self.target {
            Target::Page { .. } => format!("This page comes from the part {}.", self.part),
            Target::Recipe { .. } => format!("This recipe belongs to the part {}.", self.part),
        }
    }

    /// The same for a window. Studio asks itself about a recipe.
    pub(super) fn asks(&self) -> Option<String> {
        matches!(self.target, Target::Page { .. })
            .then(|| format!("A page of the part {} asks for this.", self.part))
    }

    pub(crate) fn route(&self, network: NetworkId) -> Route {
        let network = Some(network.to_string());
        match &self.target {
            Target::Page { address, .. } => Route::PartPage {
                name: RouteName(address.clone()),
                network,
                environment: None,
                entry: None,
                draft: None,
                revision: None,
                expected: None,
            },
            Target::Recipe { recipe } => Route::RecipeEditor {
                name: RouteName(recipe.clone()),
                network,
            },
        }
    }

    pub(crate) fn selected(&self, route: &Route) -> bool {
        match (&self.target, route) {
            (Target::Page { address, .. }, Route::PartPage { name, .. }) => address == &name.0,
            (Target::Recipe { recipe }, Route::RecipeEditor { name, .. }) => recipe == &name.0,
            _ => false,
        }
    }

    pub(crate) fn request(&self, generation: u64) -> Value {
        match &self.target {
            Target::Page { address, .. } => json!({"generation":generation, "address":address}),
            Target::Recipe { recipe } => json!({"generation":generation, "recipe":recipe}),
        }
    }
}

impl Index {
    pub(crate) fn find(&self, route: &Route) -> Option<&Listing> {
        self.items.iter().find(|item| item.selected(route))
    }

    fn filter(&mut self, catalog: &[OperationDescriptor]) {
        let offered: BTreeSet<_> = catalog
            .iter()
            .filter(|op| super::review::available(op))
            .map(|op| op.name.as_str())
            .collect();
        let mut seen = BTreeSet::new();
        self.items.retain_mut(|item| {
            if item.title.trim().is_empty() {
                return false;
            }
            match &mut item.target {
                Target::Page {
                    address,
                    operations,
                    ..
                } => {
                    operations.retain(|name| offered.contains(name.as_str()));
                    address.len() <= 96
                        && segment(address)
                        && !operations.is_empty()
                        && seen.insert(address.clone())
                }
                Target::Recipe { recipe } => {
                    recipe.len() <= 96
                        && recipe.contains('.')
                        && recipe.split('.').all(segment)
                        && seen.insert(recipe.clone())
                }
            }
        });
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Directory {
    pub data: Signal<live::Kept<Index>>,
    pub refresh: Callback<()>,
}

/// What an author can choose for a click.
pub(crate) fn words() -> Vec<Word> {
    offered(|index| &index.words)
}

/// What an author can choose for a menu.
pub(crate) fn rows() -> Vec<Rows> {
    offered(|index| &index.lists)
}

fn offered<T: Clone>(of: fn(&Index) -> &Vec<T>) -> Vec<T> {
    try_consume_context::<Directory>()
        .and_then(|directory| directory.data.read().value.as_ref().map(|i| of(i).clone()))
        .unwrap_or_default()
}

pub(crate) fn use_directory(session: Session, heartbeat: Signal<live::Heartbeat>) -> Directory {
    let (data, refresh) = live::use_kept(move || {
        let enabled = session.network.is_some()
            && [LIST, GET].iter().all(|name| {
                session
                    .catalog
                    .read()
                    .iter()
                    .any(|op| op.name == *name && op.risk == Risk::Read)
            });
        if enabled {
            // Discovery refreshes on focus, after a write and on the shared
            // heartbeat. No timer or request per installed part.
            let _ = heartbeat.read().count;
        }
        async move {
            if !enabled {
                return Ok(Index::default());
            }
            let mut index: Index = read(&(session.client)(), LIST, &json!({})).await?;
            index.filter(&session.catalog.peek());
            Ok(index)
        }
    });
    use_context_provider(|| Directory { data, refresh })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_switch_keeps_the_name_and_drops_the_old_selection() {
        let destination = NetworkId::generate();
        let original = NetworkId::generate();
        for path in ["/parts/garden", "/recipes/garden.arrive"] {
            let extra = if path.starts_with("/parts/") {
                "&environment=live&draft=old&entry=old&expected=4&revision=5"
            } else {
                ""
            };
            let route = format!("{path}?network={original}{extra}")
                .parse::<Route>()
                .unwrap();
            let next = route.with_network(Some(destination));
            let expected = format!("{path}?network={destination}")
                .parse::<Route>()
                .unwrap();
            assert_eq!(next, expected);
            assert_eq!(next.to_string().parse::<Route>().unwrap(), expected);
        }
    }

    #[test]
    fn a_new_page_round_trips_by_address_and_disappears_on_revocation() {
        let mut index: Index = serde_json::from_value(json!({"generation":4, "items":[
            {"kind":"page","part":"sky.islands","address":"islands","title":"Islands","operations":["island.list"]},
            {"kind":"page","part":"sky.islands","address":"../games","title":"Invalid","operations":["island.list"]}
        ]}))
        .unwrap();
        let op = serde_json::from_value(json!({
            "name":"island.list","summary":"","description":"","capability":"island.read",
            "risk":"read","version":1,"idempotent":true,"supports_plan":false,
            "input_schema":{},"output_schema":{}
        }))
        .unwrap();
        index.filter(&[op]);
        assert_eq!(index.items.len(), 1);
        let id = NetworkId::generate();
        let route = index.items[0].route(id);
        assert!(route.to_string().starts_with("/parts/islands?"));
        assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
        assert_eq!(route.network().unwrap(), Some(id));
        assert_eq!(index.find(&route).unwrap().title, "Islands");
        index.filter(&[]);
        assert!(index.find(&route).is_none());
    }
}
