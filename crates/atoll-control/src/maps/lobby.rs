//! Reviewed lobby maps and the groups allowed to follow them.

use std::collections::BTreeSet;

use super::*;
use atoll_kraken::{Kraken, builtin::NetworkSettings, canonical_json};
use atoll_types::ContentId;

// The generated route identifies a reviewed world and profile. Its destination
// is part of the approval. Other routes, schedules and flags remain editable.
type Lobby = (NetworkId, TemplateId);
const SETTINGS: Table<Lobby, ContentId> = Table::new("control.lobby_settings", 1);
const SELECTIONS: Table<(Lobby, BlobId), Approval> = Table::new("control.lobby_maps", 1);

// Keep the two original source fields readable. A legacy record without a
// reviewed group list cannot opt a new follower into a map.
#[derive(Serialize, Deserialize)]
struct Approval {
    map: MapId,
    selector: MapSelector,
    #[serde(default)]
    groups: BTreeSet<GroupId>,
}

impl Approval {
    fn source(self) -> MapSource {
        MapSource {
            map: self.map,
            selector: self.selector,
        }
    }
}

/// Associate a reviewed network map with a proposed lobby settings entry.
/// The caller must authorize the map publication in this same transaction.
/// This does not change any running group or publish the content proposal.
pub fn bind_lobby_map(
    tx: &mut WriteTx,
    network: NetworkId,
    template: TemplateId,
    settings: &atoll_kraken::RevisionMetadata,
    release: &atoll_world::MapRelease,
    groups: BTreeSet<GroupId>,
) -> Result<(), ApiError> {
    let lobby = (network, template);
    match tx.get(SETTINGS, &lobby)? {
        None => {
            tx.put(SETTINGS, &lobby, &settings.id, Some(0))?;
        }
        Some(row) if row.value != settings.id => {
            return Err(conflict("The lobby settings entry has changed"));
        }
        Some(_) => {}
    }
    let approval = Approval {
        map: release.candidate.map,
        selector: MapSelector::Release(release.id),
        groups,
    };
    tx.put(SELECTIONS, &(lobby, settings.digest), &approval, None)?;
    Ok(())
}

/// Return the previous approval of this exact proposal, if any.
pub fn lobby_map(
    tx: &impl ReadTransaction,
    network: NetworkId,
    template: TemplateId,
    settings: &atoll_kraken::RevisionMetadata,
) -> Result<Option<MapSource>, ApiError> {
    let lobby = (network, template);
    if tx
        .get(SETTINGS, &lobby)?
        .is_some_and(|row| row.value == settings.id)
    {
        return Ok(tx
            .get(SELECTIONS, &(lobby, settings.digest))?
            .map(|row| row.value.source()));
    }
    Ok(None)
}

/// Content followers use the same publication path as an explicit pin.
/// An older release without the settings entry keeps the original platform.
pub(crate) fn published_lobby(
    tx: &impl ReadTransaction,
    store: &Store,
    template: &PublishTemplate,
) -> Result<Option<PublishMapTemplate>, ApiError> {
    let network = template.network_id;
    let id = template.template_id;
    let Some(release) = template.manifest.content_release else {
        return Ok(None);
    };
    let cms = Kraken::new(store.clone(), network);
    let Some(approval) = followed_lobby(tx, &cms, network, id, release)? else {
        return Ok(None);
    };
    Ok(Some(PublishMapTemplate {
        template: PublishTemplate {
            network_id: network,
            template_id: id,
            manifest: template.manifest.clone(),
        },
        sources: vec![approval.source()],
        roster: lobby_roster(),
    }))
}

fn lobby_roster() -> Roster {
    Roster {
        players: 1,
        teams: BTreeMap::new(),
        capabilities: Default::default(),
    }
}

fn followed_lobby(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    network: NetworkId,
    template: TemplateId,
    release: atoll_types::ReleaseId,
) -> Result<Option<Approval>, ApiError> {
    let Some(settings) = tx.get(SETTINGS, &(network, template))? else {
        return Ok(None);
    };
    let release = cms.release(release)?;
    let Some(row) = release.content.get(&settings.value) else {
        return Ok(None);
    };
    let lobby = (network, template);
    if let Some(approval) = tx.get(SELECTIONS, &(lobby, row.digest))? {
        return Ok(Some(approval.value));
    }
    // Read exactly the released settings, never the current authored head.
    // Each approval is keyed by a canonical settings entry with one route.
    let payload = cms
        .get(row.id, Some(row.revision))?
        .filter(|entry| entry.digest == row.digest)
        .ok_or_else(|| missing("Cannot read the released lobby settings"))?
        .payload;
    let settings: NetworkSettings = serde_json::from_value(payload)
        .map_err(|_| invalid("routes", "Check the lobby's network settings"))?;
    let mut matched = None;
    for (name, destination) in settings.routes {
        let route = json!({"routes": {(name): destination}});
        let digest = BlobId::digest(&canonical_json(&route).map_err(atoll_store::Error::from)?);
        if let Some(approval) = tx.get(SELECTIONS, &(lobby, digest))?
            && matched.replace(approval.value).is_some()
        {
            return Err(invalid(
                "routes",
                "Keep only one approved gate in the lobby settings",
            ));
        }
    }
    matched.map(Some).ok_or_else(|| {
        invalid(
            "routes",
            "Review the map and gate destination before deploying this lobby",
        )
    })
}

// A content-only change keeps the serving map contract, including named
// channels, its project and any non-default roster. A reviewed scaffold can
// explicitly select a different map for this release.
pub(crate) fn following_binding(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    network: NetworkId,
    group: &crate::Group,
    release: atoll_types::ReleaseId,
) -> Result<Option<Binding>, ApiError> {
    let serving = tx
        .get(BINDINGS, &(network, group.template_id, group.revision))?
        .map(|row| row.value);
    let Some(approval) = followed_lobby(tx, cms, network, group.template_id, release)? else {
        return Ok(serving);
    };
    if !approval.groups.contains(&group.id) {
        return Err(invalid(
            "group_id",
            "This group has no approval for the lobby map. Review and apply lobby.scaffold with this group listed, then retry with group.content.set.",
        ));
    }
    let source = approval.source();
    let scope = format!("network:{network}");
    if serving.as_ref().is_some_and(|binding| {
        binding.scope == scope && binding.sources == std::slice::from_ref(&source)
    }) {
        return Ok(serving);
    }
    Ok(Some(Binding {
        scope,
        sources: vec![source],
        roster: lobby_roster(),
        registry: None,
    }))
}

// Publication and rollout are separate operations. In between, the owner
// can review a different group list or the controller can reuse a revision
// that was published earlier. Check the approval and the actual target again.
pub(crate) fn checked_following_binding(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    network: NetworkId,
    group: &crate::Group,
    release: atoll_types::ReleaseId,
    revision: Option<u64>,
) -> Result<Option<Binding>, ApiError> {
    let binding = following_binding(tx, cms, network, group, release)?;
    if let Some(revision) = revision
        && followed_revision(
            tx,
            network,
            group.template_id,
            std::iter::once(revision),
            binding.as_ref(),
        )?
        .is_none()
    {
        return Err(conflict(
            "The target revision does not have the approved lobby map",
        ));
    }
    Ok(binding)
}

// Each candidate has the same process manifest, which also pins the content
// registry. Only reuse a revision that template.publish would bind identically.
pub(crate) fn followed_revision(
    tx: &impl ReadTransaction,
    network: NetworkId,
    template: TemplateId,
    candidates: impl Iterator<Item = u64>,
    expected: Option<&Binding>,
) -> Result<Option<u64>, ApiError> {
    for revision in candidates {
        let binding = tx.get(BINDINGS, &(network, template, revision))?;
        let matches = match (binding, expected) {
            (None, None) => true,
            (Some(row), Some(expected)) => {
                row.value.scope == expected.scope
                    && row.value.sources == expected.sources
                    && row.value.roster == expected.roster
            }
            _ => false,
        };
        if matches {
            return Ok(Some(revision));
        }
    }
    Ok(None)
}

#[test]
fn following_a_release_reuses_only_a_revision_with_the_reviewed_map() {
    use atoll_store::Storage as _;
    use atoll_world::MapReleaseId;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let template = TemplateId::generate();
    let map = MapId::generate();
    let reviewed = MapSource {
        map,
        selector: MapSelector::Release(MapReleaseId::generate()),
    };
    let other = MapSource {
        map,
        selector: MapSelector::Release(MapReleaseId::generate()),
    };
    store
        .write(|tx| {
            // Revision one has no map. The others have the same manifest,
            // but only the last selects the right release, scope and roster.
            for revision in 2..=5 {
                let mut binding = Binding {
                    scope: format!("network:{network}"),
                    sources: vec![reviewed.clone()],
                    roster: lobby_roster(),
                    registry: None,
                };
                match revision {
                    2 => binding.sources = vec![other.clone()],
                    3 => binding.scope = "local".into(),
                    4 => binding.roster.players += 1,
                    _ => {}
                }
                tx.put(BINDINGS, &(network, template, revision), &binding, Some(0))?;
            }
            Ok(())
        })
        .unwrap();
    store
        .read(|tx| {
            let select = |range, source: Option<&MapSource>| {
                let expected = source.map(|source| Binding {
                    scope: format!("network:{network}"),
                    sources: vec![source.clone()],
                    roster: lobby_roster(),
                    registry: None,
                });
                followed_revision(tx, network, template, range, expected.as_ref())
            };
            assert_eq!(select(1..=4, Some(&reviewed))?, None);
            assert_eq!(select(1..=5, Some(&reviewed))?, Some(5));
            assert_eq!(select(1..=5, Some(&other))?, Some(2));
            assert_eq!(select(2..=5, None)?, None);
            assert_eq!(select(1..=5, None)?, Some(1));
            Ok(())
        })
        .unwrap();
}
