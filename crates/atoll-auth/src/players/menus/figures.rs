//! Characters and floating texts that entries of a part name. The release
//! says which ones, so nobody has to prepare a figure for them. A click on it
//! reaches every such entry that this player has taken up.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError},
};

use atoll_control::{
    ClickOutcome, MenuClick, NAMED_CLICK,
    settlement::{
        Trigger,
        interaction::{FIGURE_CLICKED, Interaction, Interactions},
        records,
    },
};
use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{HOLOGRAM, NPC},
};
use atoll_store::{Storage, Store, parts::InstalledSet};
use atoll_types::{ApiError, ContentId, NetworkId, ReleaseId};
use serde_json::json;

use super::{Authenticator, Offers, Presence, Task, Visit};

type Named = Arc<BTreeSet<ContentId>>;

/// Figures by release, for one set of installed parts at a time. A release
/// never changes, so each is looked through once.
#[derive(Default)]
pub(super) struct Figures(Mutex<BTreeMap<NetworkId, Known>>);

#[derive(Default)]
struct Known {
    generation: u64,
    releases: BTreeMap<ReleaseId, Named>,
}

/// Content types of the parts that wait for a click on a figure.
fn families(installed: &InstalledSet) -> BTreeSet<&str> {
    let parts = installed.figures();
    let exports = parts.flat_map(|(_, part)| &part.exports);
    exports
        .filter(|(_, (kind, _))| kind == "type")
        .map(|(id, _)| id.as_str())
        .collect()
}

fn figure(schema: &str) -> bool {
    matches!(schema, NPC | HOLOGRAM)
}

impl Figures {
    /// What the servers of a release report. A player can still be at an
    /// entry of an earlier release, so those that somebody keeps count too.
    /// Without a part that waits for a click nothing is read.
    pub(super) fn named(
        &self,
        store: &Store,
        network: NetworkId,
        release: Option<ReleaseId>,
        installed: &InstalledSet,
    ) -> BTreeSet<ContentId> {
        let families = families(installed);
        let Some(release) = release.filter(|_| !families.is_empty()) else {
            return BTreeSet::new();
        };
        let read = || -> Result<BTreeSet<ContentId>, ApiError> {
            let mut releases = store.read(|tx| records::retained_releases(tx, network))?;
            releases.insert(release);
            let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let known = all.entry(network).or_default();
            if known.generation != installed.generation {
                known.releases.clear();
                known.generation = installed.generation;
            }
            known.releases.retain(|id, _| releases.contains(id));
            let cms = Kraken::new(store.clone(), network);
            let mut named = BTreeSet::new();
            for id in releases {
                let found = match known.releases.get(&id) {
                    Some(found) => found.clone(),
                    None => {
                        let manifest = cms.release(id)?;
                        let rows = manifest.content.values();
                        let rows = rows
                            .filter(|row| !row.tombstone && families.contains(row.schema.as_str()));
                        let edges = rows.flat_map(|row| &row.dependencies);
                        let edges = edges.filter(|edge| figure(&edge.schema));
                        let found = Named::new(edges.map(|edge| edge.id).collect());
                        known.releases.insert(id, found.clone());
                        found
                    }
                };
                named.extend(found.iter().copied());
            }
            Ok(named)
        };
        read().unwrap_or_else(|error| {
            // Every other click has to go on without them.
            tracing::warn!(code = ?error.code, %release, "The figures of parts were not read");
            BTreeSet::new()
        })
    }
}

/// A click on a figure, before it is known for which entries it counts.
#[derive(Debug)]
pub(super) struct Heard {
    visit: Visit,
    release: ReleaseId,
    figure: ContentId,
    families: BTreeSet<String>,
}

/// Follow a click on a figure to the entries. The server only names the
/// figure, which has to be in its release.
pub(super) fn task(
    offers: &Offers,
    manifest: &ReleaseManifest,
    click: &MenuClick,
    visit: Visit,
) -> Option<Task> {
    let release = manifest.release;
    let known = click.slot == NAMED_CLICK && click.page == 0 && click.release == Some(release);
    let id = click.menu.filter(|_| known)?;
    let row = manifest.content.get(&id)?;
    let families = families(&offers.installed);
    if row.tombstone || !figure(&row.schema) || families.is_empty() {
        return None;
    }
    Some(Task::Heard(Arc::new(Heard {
        visit,
        release,
        figure: id,
        families: families.into_iter().map(str::to_owned).collect(),
    })))
}

impl Heard {
    pub(super) fn handle(
        &self,
        auth: &Authenticator,
        network: NetworkId,
        click: &MenuClick,
        parts: Option<&dyn Interactions>,
    ) -> Result<ClickOutcome, ApiError> {
        let Presence::Here(player, _) = auth.presence(network, click)? else {
            return Ok(ClickOutcome::Expired);
        };
        let Some(parts) = parts else {
            return Ok(ClickOutcome::Unavailable);
        };
        let started = auth
            .store
            .read(|tx| records::enrolments(tx, network, player))?;
        let cms = Kraken::new(auth.store.clone(), network);
        let mut outcome = ClickOutcome::Done;
        for pins in started {
            if !self.families.contains(&pins.family) {
                continue;
            }
            // The player goes by the version that they have taken up.
            let entry = cms.get(pins.root.id, Some(pins.root.revision))?;
            let named = entry.is_some_and(|entry| {
                let mut edges = entry.dependencies.iter();
                edges.any(|edge| edge.id == self.figure)
            });
            if !named {
                continue;
            }
            let (visit, release) = (self.visit.clone(), self.release);
            let checked = click.clone();
            let interaction = Interaction {
                network,
                event: Trigger {
                    id: format!(
                        "figure/{}/{}/{}/{}",
                        click.instance_id, click.generation, click.sequence, pins.root.id
                    ),
                    kind: FIGURE_CLICKED.into(),
                    version: 1,
                    source: self.figure.to_string(),
                    occurred_at: u64::try_from(click.at.into_jiff().as_millisecond())
                        .unwrap_or_default(),
                    body: json!({"figure": self.figure}),
                    // As for every click, the verified visit stays with the
                    // host and is checked again in the settlement.
                    proof: None,
                },
                player,
                recipient: click.player,
                pins,
                check: Arc::new(move |tx| visit.recheck(tx, network, release, &checked, player)),
            };
            if let Err(error) = parts.handle(&interaction) {
                // One entry that fails must not cost the others the click.
                tracing::warn!(code = ?error.code, "An entry missed a click on a figure");
                outcome = super::unanswered(&error);
            }
        }
        Ok(outcome)
    }
}
