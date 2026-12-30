//! Copy list, authorized player names, map and connection information.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, TemplateId, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, KeyValue, format_number,
    page::{Ago, CopyField, Details, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{
    Replica, failure,
    groups::{ServerLink, allowed},
    health::Health,
    history::History,
    read,
    settings::{Placement, policy_line},
    summary::{GroupRow, kind, ticks},
};
use crate::{Route, control, live, workspace::Session};

#[component]
pub(super) fn Overview(
    network: NetworkId,
    row: GroupRow,
    copy: Option<InstanceId>,
    earlier: bool,
    editing: bool,
    editable: bool,
    on_count: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let can = |name| allowed(&session, name);
    let selected = row.replicas.iter().find(|r| Some(r.base.id) == copy);
    let group = &row.group;
    let revision = selected.map_or(group.revision, |r| r.revision);
    let active = row
        .replicas
        .iter()
        .filter(|r| !r.base.phase.terminal())
        .count();
    let pending = group
        .rollout
        .as_ref()
        .is_some_and(|update| update.pending());
    let host = server_join(session.live.read().join.as_ref(), group.id);
    let mut directory = row
        .replicas
        .iter()
        .filter(|r| copy.is_none_or(|id| id == r.base.id) && !r.base.phase.terminal())
        .map(|r| r.base.id)
        .collect::<Vec<_>>();
    directory.sort_unstable();
    // A copy still on an earlier version may show players another map.
    let running = if copy.is_some() {
        Vec::new()
    } else {
        row.replicas
            .iter()
            .filter(|r| !r.base.phase.terminal() && r.revision != revision)
            .map(|r| r.revision)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
    };
    let restart =
        restart_private(network, &row).filter(|_| crate::games::available(&session.catalog.read()));
    let policy = policy_line(group).filter(|_| restart.is_none());
    rsx! {
        div { class: "servers-columns",
            div {
                if !directory.is_empty() && can("player.directory") {
                    Here { key: "{network}-{group.id}-{copy:?}-{directory:?}", copies:directory.clone() }
                }
                if active > 1 && copy.is_none() {
                    Copies { network, row:row.clone(), copy, console:can("instance.logs"), technical:false }
                }
                if let Some(versions) = restart {
                    p { class:"servers-policy", "This private copy is stopped. "
                        Link { to:versions, "Start it again under Versions" }
                    }
                }
                if row.game.is_none() && group.kind.as_deref().map(crate::words::kind) == Some("Development") {
                    super::create::Temporary { network }
                }
                if let Some(policy) = policy {
                    div { class:"ui-row servers-policy",
                        span { "{policy}" }
                        if !editing {
                            Button { id:"server-rules", label:if editable && !pending { "Change" } else { "Rules" },
                                variant:ButtonVariant::Link,on_press:on_count }
                        }
                    }
                }
            }
            div { class:"servers-aside",
                if can("map.template.resolve") && can("tiles.thumbnail") && can("tiles.status") && can("map.list") {
                    for (version, running) in [(revision, running)] {
                        Picture { key: "{group.template_id}-{version}-{running:?}", network, template:group.template_id,
                            revision:version, running:running.clone() }
                    }
                }
                if let Some((address,local_only)) = host {
                    Join { address, local_only }
                }
            }
        }
        for expanded in [earlier] {
            History { key:"{expanded}", network, row:row.clone(), copy, expanded }
        }
        Details { label:"Technical details", open:false, remember:"server-details",
            div { class:"ui-stack",
                {facts(&row, selected)}
                if !row.replicas.is_empty() {
                    Copies { network,row:row.clone(),copy,console:can("instance.logs"),technical:true }
                }
                Placement { network, row:row.clone() }
                if can("template.list") {
                    TemplateName { network, template: group.template_id }
                }
                if let Some(replica) = selected && can("node.health") {
                    for lifetime in [replica] {
                        Health { key:"{lifetime.base.id}-{lifetime.generation}", network,
                            node:lifetime.node_id, instance:lifetime.base.id, generation:lifetime.generation }
                    }
                }
                {super::history::diagnostics(&row, copy)}
            }
        }
    }
}

/// Atoll stops a private copy when nobody is on it. The page of its game
/// starts it with the newest build, which a higher count here would not do.
fn restart_private(network: NetworkId, row: &GroupRow) -> Option<Route> {
    let game = row.game.as_ref().filter(|game| game.private)?;
    (row.desired == 0 && !row.sleeping() && row.replicas.iter().all(|r| r.base.phase.terminal()))
        .then(|| Route::game_tab(network, &game.key, "versions"))
}

fn facts(row: &GroupRow, selected: Option<&Replica>) -> Element {
    let group = &row.group;
    let mut items = vec![
        ("Kind".into(), kind(group).to_owned()),
        ("Environment".into(), group.environment.clone()),
        (
            "Version".into(),
            format_number(selected.map_or(group.revision, |r| r.revision)),
        ),
        (
            if row.game.is_some() {
                "Connections per copy"
            } else {
                "Seats per copy"
            }
            .into(),
            format_number(group.capacity.players),
        ),
    ];
    let speed = selected.map_or_else(|| row.speed(), Replica::speed);
    if let Some(rate) = speed {
        items.push(("Ticks per second".into(), ticks(rate)));
    }
    if let Some(copy) = selected {
        items.extend([
            ("Generation".into(), format_number(copy.generation)),
            ("Port".into(), copy.port.to_string()),
            ("Automatic restarts".into(), format_number(copy.restarts)),
        ]);
    } else {
        items.push((
            "Running".into(),
            format!("{} of {}", row.running(), row.desired),
        ));
        if let Some(idle) = row.idle_seats() {
            items.push(("Free seats".into(), format_number(idle)));
        }
        let mut counts = std::collections::BTreeMap::new();
        for replica in &row.replicas {
            *counts.entry(replica.base.phase).or_insert(0_u32) += 1;
        }
        for (phase, count) in counts {
            items.push((format!("{phase:?}"), format_number(count)));
        }
    }
    rsx! {
        KeyValue { items, compact_terms:true }
        CopyField { label:"Server ID", value:group.id.to_string(), compact:true }
        CopyField { label:"Template ID", value:group.template_id.to_string(), compact:true }
        if selected.is_none() && super::groups::restartable(row) {
            p { "Restart saves the current settings as a new version, then replaces one copy at a time. If a replacement fails, the saved version stays available." }
        }
        if let Some(copy) = selected {
            CopyField { label:"Copy ID", value:copy.base.id.to_string(), compact:true }
            CopyField { label:"Machine ID", value:copy.node_id.to_string(), compact:true }
            if let Some(at) = copy.base.runtime_at {
                p { "Last report " Ago { at:at.to_string() } }
            } else if !copy.base.phase.terminal() { p { "No current report." } }
        }
        if let Some(update) = &group.rollout {
            p { "From version {update.from} to {update.to} · {update.status.replace('_', \" \")}" }
            if let Some(reason) = &update.recovery { p { "{reason}" } }
        }
    }
}

#[component]
fn TemplateName(network: NetworkId, template: TemplateId) -> Element {
    #[derive(Deserialize)]
    struct Named {
        id: TemplateId,
        name: String,
    }
    let session = use_context::<Session>();
    let mut names = use_resource(move || async move {
        control::list::<Named>(
            &(session.client)(),
            "template.list",
            json!({"network_id":network}),
        )
        .await
        .map(|all| all.into_iter().find(|t| t.id == template).map(|t| t.name))
    });
    let result = names.read();
    match result.as_ref() {
        Some(Ok(Some(name))) => rsx! { p { "Template · {name}" } },
        Some(Err(error)) => {
            rsx! { Trouble { title:"Couldn’t load the template name", body:failure(error),on_retry:move |_| names.restart() } }
        }
        _ => rsx! {},
    }
}

#[component]
pub(super) fn Copies(
    network: NetworkId,
    row: GroupRow,
    copy: Option<InstanceId>,
    console: bool,
    technical: bool,
) -> Element {
    // Older, successfully retired copies never turn a healthy group yellow.
    // Keep an unreplaced failure on the surface until recovery.
    let missing = row.running() < row.desired;
    let (active, old): (Vec<_>, Vec<_>) = row
        .replicas
        .iter()
        .filter(|r| copy.is_none_or(|id| r.base.id == id))
        .partition(|r| {
            copy.is_some()
                || !r.base.phase.terminal()
                || (r.base.phase == control::Phase::Failed
                    && r.revision == row.group.revision
                    && missing)
        });
    let label = crate::words::older(old.len());
    rsx! {
        if active.is_empty() {
            if row.sleeping() { p { "This server starts on demand." } }
            else if row.desired == 0 { p { "This server is stopped. Change how many run to start it again." } }
            else { p { "Waiting for a machine to start this server." } }
        } else {
            {table(network, &row, &active, console, technical)}
        }
        if technical && !old.is_empty() {
            p { class:"servers-note", "{label}" }
            {table(network, &row, &old, console, true)}
        }
    }
}

fn table(
    network: NetworkId,
    row: &GroupRow,
    copies: &[&Replica],
    console: bool,
    technical: bool,
) -> Element {
    let show_memory = technical && copies.iter().any(|r| memory(r).is_some());
    let show_players = copies.iter().any(|r| !r.base.phase.terminal());
    let group = row.group.id;
    rsx! {
        div { class:"servers-scroll", role:"region", aria_label:"Copies", tabindex:"0",
            table { class:"servers-table servers-copies", aria_label:"Server copies",
                thead { tr {
                    th { scope:"col", "Server" }
                    th { scope:"col", "State" }
                    if show_players { th { scope:"col", "Players" } }
                    if show_memory { th { scope:"col", "Memory" } }
                    if console { th { scope:"col", aria_label:"Open console" } }
                } }
                tbody {
                    for r in copies {
                        tr { key:"{r.base.id}",
                            th { scope:"row", ServerLink { label:row.name(r),
                                href:Route::instance(Some(network),group,r.base.id,None,None,None).to_string() } }
                            td { StateText { mood:r.state().0, text:r.state().1 } }
                            if show_players { td { "data-label":"Players", {r.connections().map_or_else(|| "Unknown".into(),format_number)} } }
                            if show_memory { td { "data-label":"Memory", {memory(r).unwrap_or_else(|| "Unknown".into())} } }
                            if console {
                                td { Button { label:"Console", variant:ButtonVariant::Secondary, size:ControlSize::Small,
                                    shell_link:true, href:Route::instance(Some(network),group,r.base.id,Some("console"),None,None).to_string() } }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn memory(copy: &Replica) -> Option<String> {
    let bytes = copy.base.runtime.as_ref()?.metrics.rss_bytes?;
    (bytes > 0).then(|| format!("{} MB", format_number(bytes.div_ceil(1_000_000))))
}

#[derive(Clone, Deserialize, PartialEq)]
struct Directory {
    players: Vec<Player>,
    total: u32,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Player {
    name: String,
    reference: Option<String>,
    server: InstanceId,
    online_since: Timestamp,
}

#[component]
fn Here(copies: Vec<InstanceId>) -> Element {
    let session = use_context::<Session>();
    let server = match copies.as_slice() {
        [server] => Some(*server),
        _ => None,
    };
    let (list, mut poll, _) = super::polling::use_list(
        session.query("player.directory", json!({"limit":500, "server":server})),
        60_000,
        async move |client, _: &mut ()| {
            let mut input = json!({"limit":500});
            if let Some(server) = server {
                input["server"] = json!(server);
            }
            read::<Directory>(&client, "player.directory", &input).await
        },
    );
    let data = list.read();
    let Some(directory) = &data.value else {
        return match &data.error {
            None => rsx! {Waiting {what:"Players"}},
            Some(error) => {
                rsx! { Trouble { title:"Couldn’t load players", body:failure(error),on_retry:move |_|poll.restart() } }
            }
        };
    };
    let mut here = directory
        .players
        .iter()
        .filter(|p| copies.contains(&p.server))
        .collect::<Vec<_>>();
    here.sort_by_key(|player| player.online_since);
    let partial = directory.players.len() < directory.total as usize;
    rsx! {
        if let Some(at)=data.stale_since(){live::RefreshNotice {last_success:at,on_retry:move |_|poll.restart()}}
        if !here.is_empty() || partial {
            section { class:"servers-players",
                h2 { "Players here" }
                ul {
                    for player in here {
                        li {
                            if let Some(reference) = &player.reference {
                                Link { class:"servers-name",to:format!("{}#player={reference}", Route::players(session.network)), "{player.name}" }
                            } else { strong { "{player.name}" } }
                            span { class:"servers-joined", " joined " Ago { at:player.online_since.to_string() } }
                        }
                    }
                }
                if partial { p { class:"servers-note", "Only players in the first 500 results are shown." } }
            }
        }
    }
}

#[derive(Deserialize, PartialEq)]
struct Resolved {
    map: String,
    revision: String,
}
#[derive(Deserialize)]
struct MapName {
    id: String,
    name: String,
}

struct Preview {
    name: String,
    map: String,
    revision: String,
    /// Somebody is playing on another map right now.
    differs: bool,
}

fn preview(resolved: Resolved, names: Vec<MapName>, differs: bool) -> Option<Preview> {
    let name = names.into_iter().find(|row| row.id == resolved.map)?.name;
    Some(Preview {
        name,
        map: resolved.map,
        revision: resolved.revision,
        differs,
    })
}

async fn picture(
    client: &Client,
    network: NetworkId,
    template: TemplateId,
    revision: u64,
    running: &[u64],
) -> Result<Option<Preview>, ApiError> {
    let resolve = |revision: u64| async move {
        read::<Resolved>(
            client,
            "map.template.resolve",
            &json!({"network_id":network,"template_id":template,"revision":revision}),
        )
        .await
    };
    let map = resolve(revision).await?;
    let mut differs = false;
    for earlier in running {
        differs |= resolve(*earlier).await.ok().as_ref() != Some(&map);
    }
    let names = control::list(client, "map.list", json!({"include_archived":true})).await?;
    Ok(preview(map, names, differs))
}

#[component]
fn Picture(network: NetworkId, template: TemplateId, revision: u64, running: Vec<u64>) -> Element {
    let session = use_context::<Session>();
    let mut image = use_resource(move || {
        let running = running.clone();
        async move { picture(&(session.client)(), network, template, revision, &running).await }
    });
    let result = image.read();
    match result.as_ref() {
        Some(Ok(Some(preview))) => {
            rsx! {
                figure { class:"servers-picture", aria_label:"Map of {preview.name}",
                    crate::map_picture::MapPicture { map:preview.map.clone(),revision:preview.revision.clone() }
                    figcaption { strong { "{preview.name}" } span { class:"servers-note",
                        if preview.differs { "Map for new starts" } else { "Map" }
                    } }
                }
            }
        }
        Some(Err(e)) if !matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => rsx! {
            Trouble { title:"Couldn’t load the map", body:failure(e), on_retry:move |_| image.restart() }
        },
        _ => rsx! {},
    }
}

// The proxy supplies the complete address, including any non-default port.
// The frame already shows the network address with its own local-only notice.
fn server_join(join: Option<&live::JoinAddress>, group: GroupId) -> Option<(String, bool)> {
    let join = join?;
    let host = join.for_group(group)?;
    let address = host
        .address
        .as_ref()
        .filter(|value| !value.trim().is_empty() && Some(*value) != join.address.as_ref())?;
    Some((address.clone(), host.local_only))
}

#[component]
fn Join(address: String, local_only: bool) -> Element {
    rsx! {
        CopyField { label:"Players join at",value:address,
            hint:local_only.then(|| "Only from this computer.".to_string()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_the_resolved_revision_and_its_own_name() {
        let map = || Resolved {
            map: "court".into(),
            revision: "pinned".into(),
        };
        let names = vec![
            MapName {
                id: "other".into(),
                name: "Island".into(),
            },
            MapName {
                id: "court".into(),
                name: "Courtyard".into(),
            },
        ];
        let shown = preview(map(), names, false).unwrap();
        assert_eq!(shown.name, "Courtyard");
        assert_eq!(shown.map, "court");
        assert_eq!(shown.revision, "pinned");
        assert!(preview(map(), Vec::new(), false).is_none());
    }

    #[test]
    fn only_the_proxys_dedicated_address_is_advertised_with_its_port_and_scope() {
        let group = GroupId::generate();
        let mut join:live::JoinAddress=serde_json::from_value(json!({
            "address":"localhost:25580", "local_only":true,
            "hosts":[{"group_id":group,"address":"court.localhost:25580","local_only":true,"selection":"group","room":true}]
        })).unwrap();
        assert_eq!(server_join(None, group), None);
        assert_eq!(server_join(Some(&join), GroupId::generate()), None);
        let (address, local_only) = server_join(Some(&join), group).unwrap();
        assert_eq!(address, "court.localhost:25580");
        let html = dioxus::ssr::render_element(rsx! { Join {address, local_only} });
        assert!(
            html.contains("Only from this computer.") && html.contains("court.localhost:25580")
        );
        join.hosts[0].local_only = false;
        join.hosts[0].address = Some("court.example.invalid".into());
        let (address, local_only) = server_join(Some(&join), group).unwrap();
        let public = dioxus::ssr::render_element(rsx! {Join {address,local_only}});
        assert!(!public.contains("Only from this computer."));
        join.hosts[0].selection = "deny".into();
        assert_eq!(server_join(Some(&join), group), None);
        join.hosts[0].selection = "group".into();
        join.hosts[0].address = join.address.clone();
        assert_eq!(server_join(Some(&join), group), None);
        join.hosts[0].address = None;
        assert_eq!(server_join(Some(&join), group), None);
    }
}
