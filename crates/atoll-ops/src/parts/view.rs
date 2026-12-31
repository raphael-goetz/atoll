use std::collections::BTreeMap;

use atoll_control::settlement::{failures, records};
use atoll_part::Kind;
use atoll_store::{ReadTransaction, Storage, parts::InstalledPart};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::active::{choices, load};
use crate::{Context, Operation, ReadOperation, Risk, WriteServices};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    /// Permanent dotted ID of the installed part.
    pub id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Empty {}

#[derive(Serialize, JsonSchema)]
pub(super) struct ListOutput {
    generation: u64,
    items: Vec<Summary>,
}

#[derive(Serialize, JsonSchema)]
struct Summary {
    id: String,
    version: String,
    enabled: bool,
    summary: String,
    /// What keeps the part from doing its work, in one or two sentences.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Detail {
    #[serde(flatten)]
    part: Summary,
    /// Whether part.problem.dismiss takes something of the problem away.
    dismissible: bool,
    rights: Vec<String>,
    /// Rights that this part defines itself. Owners and administrators hold
    /// them in this network and can give them to others.
    defines: Vec<String>,
    contributions: Vec<Contribution>,
    replacements: Vec<Choice>,
    /// Recipes of this part that run in a version of your own.
    own_recipes: Vec<String>,
    requires: Vec<String>,
    /// Lists that players can open, with the command of each.
    lists: Vec<Rows>,
}

/// Rows that players open from a menu or with a chat command.
#[derive(Serialize, JsonSchema)]
pub(super) struct Rows {
    list: String,
    title: String,
    /// Without the slash.
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    /// Whether players can use the command.
    on: bool,
}

#[derive(Serialize, JsonSchema)]
struct Contribution {
    id: String,
    kind: String,
}

#[derive(Serialize, JsonSchema)]
struct Choice {
    recipe: String,
    step: String,
    with: String,
}

pub(super) fn kind(kind: &Kind) -> &'static str {
    match kind {
        Kind::Type {} => "type",
        Kind::Texts {} => "texts",
        Kind::Pack { .. } => "pack",
        Kind::State { .. } => "state",
        Kind::Event { .. } => "event",
        Kind::Service { .. } => "service",
        Kind::Game { .. } => "game",
        Kind::Fact {} => "fact",
        Kind::Operation {} => "operation",
        Kind::Page {} => "page",
        Kind::List { .. } => "list",
        Kind::Recipe {} => "recipe",
    }
}

fn describes<'a>(kinds: impl Iterator<Item = &'a str>) -> String {
    let mut counts = BTreeMap::new();
    for kind in kinds {
        *counts.entry(kind).or_insert(0usize) += 1;
    }
    if counts.is_empty() {
        return "No contributions".into();
    }
    // Keep the list short. Inspect and the review always give every name.
    let mut labels = Vec::new();
    let mut groups = counts.into_iter().collect::<Vec<_>>();
    groups.sort_by_key(|(kind, _)| match *kind {
        "type" => 0,
        "page" => 1,
        "service" | "game" => 2,
        _ => 3,
    });
    for &(kind, n) in groups.iter().take(3) {
        let name = match kind {
            "texts" => "text file",
            "state" => "record type",
            other => other,
        };
        let suffix = if n == 1 { "" } else { "s" };
        labels.push(format!("{n} {name}{suffix}"));
    }
    if groups.len() > 3 {
        let rest = groups[3..].iter().map(|(_, n)| n).sum::<usize>();
        labels.push(format!("{rest} more"));
    }
    labels.join(", ")
}

fn summary(id: &str, part: &InstalledPart) -> Summary {
    Summary {
        id: id.to_owned(),
        version: part.version.clone(),
        enabled: part.enabled,
        summary: describes(part.exports.values().map(|(kind, _)| kind.as_str())),
        problem: None,
    }
}

/// Parts that do not run or lack their operations, each with what helps.
#[derive(Default)]
pub(crate) struct Problems(pub(crate) BTreeMap<String, String>);

const FULL: &str = "This part has saved 10 million records or 4 GiB in this network. It can change and delete them, but not add more. Ask its author to keep less.";

/// The part of a problem that nobody can repair any more. It is there to be
/// read, and part.problem.dismiss takes it away.
pub(super) fn past(health: failures::Health) -> Option<String> {
    let waiting = failures::Health {
        waiting: health.waiting,
        ..Default::default()
    };
    if problem(health) == problem(waiting) {
        return None;
    }
    problem(failures::Health {
        waiting: 0,
        ..health
    })
}

fn problem(health: failures::Health) -> Option<String> {
    let mut lines = Vec::new();
    if health.waiting > 0 {
        let what = match health.waiting {
            1 => "a delivery".to_owned(),
            n => format!("{n} deliveries"),
        };
        lines.push(format!(
            "This part could not finish {what}, such as a finished round or an alarm. Atoll keeps trying."
        ));
    }
    if health.given_up > 0 {
        let (what, it) = match health.given_up {
            1 => ("a delivery".to_owned(), "it"),
            n => (format!("{n} deliveries"), "they"),
        };
        lines.push(format!(
            "Atoll gave up {what}, because {it} failed for three days, too many were waiting or an update removed the recipe. Update the part or turn it off."
        ));
    }
    if health.lists.pictures {
        lines.push("A list asked for a picture that Minecraft does not have, so players saw paper. The log of Atoll names it.".into());
    }
    if health.lists.entries {
        lines.push(
            "A list left out entries that Atoll could not read. The log of Atoll says why.".into(),
        );
    }
    if health.click && lines.is_empty() {
        lines.push(
            "The last click on something of this part failed. The player can click again.".into(),
        );
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

impl Summary {
    // Keep changing service health out of the installation plan and its
    // digest. Only the live list and inspection read this status. Nothing is
    // delivered to a part that is off. The answer says whether some of it is
    // over and can be dismissed.
    fn show_problem(
        &mut self,
        tx: &impl ReadTransaction,
        network: NetworkId,
        known: Option<&String>,
    ) -> atoll_store::Result<bool> {
        if !self.enabled {
            return Ok(false);
        }
        self.problem = known.cloned();
        if self.problem.is_none() && records::full(tx, network, &self.id)? {
            self.problem = Some(FULL.into());
        }
        if self.problem.is_some() {
            return Ok(false);
        }
        let health = failures::health(tx, network, &self.id)?;
        self.problem = problem(health);
        Ok(past(health).is_some())
    }
}

#[test]
fn list_summarizes_the_main_contributions_without_losing_the_total() {
    assert_eq!(
        describes(["state", "texts"].into_iter()),
        "1 record type, 1 text file"
    );
    assert_eq!(
        describes(["type", "type", "operation", "service", "page", "recipe"].into_iter()),
        "2 types, 1 page, 1 service, 2 more"
    );
}

pub(super) fn rows(part: &InstalledPart) -> impl Iterator<Item = Rows> {
    part.offers.lists.iter().map(|(id, list)| Rows {
        list: id.clone(),
        title: list.title.clone(),
        command: list.command.clone(),
        on: list.command.is_some() && !part.muted.contains(id),
    })
}

pub(super) fn detail(id: &str, part: &InstalledPart) -> Detail {
    Detail {
        part: summary(id, part),
        dismissible: false,
        rights: part.grants.iter().cloned().collect(),
        defines: part.defines.iter().cloned().collect(),
        requires: part.requires.keys().cloned().collect(),
        contributions: part
            .exports
            .iter()
            .map(|(name, (kind, _))| Contribution {
                id: name.clone(),
                kind: kind.clone(),
            })
            .collect(),
        own_recipes: part.recipes.keys().cloned().collect(),
        lists: rows(part).collect(),
        replacements: choices(part)
            .into_iter()
            .map(|choice| Choice {
                recipe: choice.recipe,
                step: choice.step,
                with: choice.with,
            })
            .collect(),
    }
}

pub(super) fn missing() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        "This part is not installed in the selected network",
    )
}

pub(super) struct List;
pub(super) struct Inspect;

impl Operation for List {
    type Input = Empty;
    type Output = ListOutput;
    const NAME: &'static str = "part.list";
    const SUMMARY: &'static str = "List installed parts";
    const DESCRIPTION: &'static str = "See each part's version, contributions, on or off state and problems in the selected network.";
    const CAPABILITY: &'static str = "parts.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<ListOutput, ApiError> {
        let n = super::network(ctx)?;
        let known = ctx.service::<Problems>()?.0.clone();
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let (_, set) = load(tx, n)?;
                let mut output = ListOutput {
                    generation: set.generation,
                    items: set.parts.iter().map(|(id, p)| summary(id, p)).collect(),
                };
                for part in &mut output.items {
                    part.show_problem(tx, n, known.get(&part.id))?;
                }
                Ok(output)
            })
        })
        .await
        .map_err(atoll_store::Error::from)??)
    }
}

impl Operation for Inspect {
    type Input = Target;
    type Output = Detail;
    const NAME: &'static str = "part.inspect";
    const SUMMARY: &'static str = "Inspect an installed part";
    const DESCRIPTION: &'static str = "See the part's contributions, problems, the rights it asks for and defines, dependencies, the lists and commands for players and local recipe choices in the selected network.";
    const CAPABILITY: &'static str = "parts.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Inspect {
    async fn execute(&self, ctx: &Context, input: Target) -> Result<Detail, ApiError> {
        let n = super::network(ctx)?;
        let known = ctx.service::<Problems>()?.0.get(&input.id).cloned();
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let (_, set) = load(tx, n)?;
                let part = set.parts.get(&input.id).ok_or_else(missing)?;
                let mut output = detail(&input.id, part);
                output.dismissible = output.part.show_problem(tx, n, known.as_ref())?;
                Ok(output)
            })
        })
        .await
        .map_err(atoll_store::Error::from)??)
    }
}
