//! Copy list, authorized player names, map and connection information.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, TemplateId, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, KeyValue, format_number,
    page::{Ago, CopyField, Details, StateText, Trouble, Waiting},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Replica, failure,
    groups::{ServerLink, allowed},
    health::Health,
    history::History,
    read,
    settings::{Placement, policy_line},
    summary::{GroupRow, kind, ticks},
};
use crate::{
    Route, control, live,
    workspace::{JoinAddress, Session},
};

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
    let queues = can("queue.settings.get");
    let routes = can("routing.policy.get");
    let active = row
        .replicas
        .iter()
        .filter(|r| !r.base.phase.terminal())
        .count();
    let pending = group
        .rollout
        .as_ref()
        .is_some_and(|update| update.pending());
    let join = session.live.read().join.clone();
    let host = join
        .as_ref()
        .and_then(|j| j.for_group(group.id))
        .and_then(|h| h.address.clone());
    let directory = row
        .replicas
        .iter()
        .filter(|r| copy.is_none_or(|id| id == r.base.id) && !r.base.phase.terminal())
        .map(|r| r.base.id)
        .collect::<Vec<_>>();
    rsx! {
        div { class: "servers-columns",
            div {
                if !directory.is_empty() && can("player.directory") {
                    Here { key: "{network}-{group.id}-{copy:?}", copies:directory }
                }
                if active > 1 && copy.is_none() {
                    Copies { network, row:row.clone(), copy, console:can("instance.logs"), technical:false }
                }
                div { class:"ui-row servers-policy",
                    span { "{policy_line(group)}" }
                    if !editing {
                        Button { id:"server-rules", label:if editable && !pending { "Change" } else { "Rules" },
                            variant:ButtonVariant::Link,on_press:on_count }
                    }
                }
            }
            div { class:"servers-aside",
                if can("map.template.resolve") && can("tiles.thumbnail") && can("map.list") {
                    for version in [revision] {
                        Picture { key: "{group.template_id}-{version}", network, template:group.template_id, revision:version }
                    }
                }
                if let Some(address) = host {
                    Join { address }
                } else if join.is_none() && (queues || routes) {
                    for id in [group.id] {
                        Address { key:"{id}-{queues}-{routes}", network, group:id, queues, routes }
                    }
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
            "Seats per copy".into(),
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
    let mut list = use_signal(|| None::<Result<Directory, String>>);
    let mut poll = use_future(use_reactive((&copies,), move |(copies,)| async move {
        let mut input = json!({"limit":500});
        if let [server] = copies.as_slice() {
            input["server"] = json!(server);
        }
        loop {
            live::wait_until_visible().await;
            let result = read::<Directory>(&(session.client)(), "player.directory", &input).await;
            if matches!(&result,Err(error) if error.code == ErrorCode::Unauthorized) {
                session.expired.call(());
                return;
            }
            list.set(Some(result.map_err(|e| failure(&e))));
            live::wait(10_000).await;
        }
    }));
    let data = list.read();
    let directory = match data.as_ref() {
        None => return rsx! { Waiting { what:"Players" } },
        Some(Err(message)) => {
            return rsx! { Trouble { title:"Couldn’t load players", body:message.clone(), on_retry:move |_| poll.restart() } };
        }
        Some(Ok(data)) => data,
    };
    let mut here = directory
        .players
        .iter()
        .filter(|p| copies.contains(&p.server))
        .collect::<Vec<_>>();
    here.sort_by_key(|player| player.online_since);
    let partial = directory.players.len() < directory.total as usize;
    rsx! {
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

#[derive(Deserialize)]
struct Resolved {
    map: String,
    revision: String,
}
#[derive(Deserialize)]
struct Thumbnail {
    digest: String,
    data_base64: String,
}

#[derive(Deserialize)]
struct MapName {
    id: String,
    name: String,
}

struct Preview {
    name: String,
    src: String,
}

fn preview(
    map: &Resolved,
    image: Thumbnail,
    names: Vec<MapName>,
) -> Result<Option<Preview>, ApiError> {
    let Some(name) = names.into_iter().find(|row| row.id == map.map) else {
        return Ok(None);
    };
    if !STANDARD
        .decode(&image.data_base64)
        .is_ok_and(|bytes| blake3::hash(&bytes).to_hex().as_str() == image.digest)
    {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "Couldn’t verify the map picture.",
        ));
    }
    Ok(Some(Preview {
        name: name.name,
        src: format!("data:image/png;base64,{}", image.data_base64),
    }))
}

async fn picture(
    client: &Client,
    network: NetworkId,
    template: TemplateId,
    revision: u64,
) -> Result<Option<Preview>, ApiError> {
    let map: Resolved = read(
        client,
        "map.template.resolve",
        &json!({"network_id":network,"template_id":template,"revision":revision}),
    )
    .await?;
    let image: Thumbnail = read(
        client,
        "tiles.thumbnail",
        &json!({"map":map.map,"revision":map.revision,"preset":"overhead"}),
    )
    .await?;
    let names = control::list(client, "map.list", json!({"include_archived":true})).await?;
    preview(&map, image, names)
}

#[component]
fn Picture(network: NetworkId, template: TemplateId, revision: u64) -> Element {
    let session = use_context::<Session>();
    let mut image = use_resource(move || async move {
        picture(&(session.client)(), network, template, revision).await
    });
    let result = image.read();
    match result.as_ref() {
        Some(Ok(Some(preview))) => {
            rsx! {
                figure { class:"servers-picture",
                    img { src:preview.src.clone(), alt:"Overhead view of {preview.name}" }
                    figcaption { strong { "{preview.name}" } span { class:"servers-note", "Map for new starts" } }
                }
            }
        }
        Some(Err(e)) if !matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => rsx! {
            Trouble { title:"Couldn’t load the map", body:failure(e), on_retry:move |_| image.restart() }
        },
        _ => rsx! {},
    }
}

fn join_host(settings: &Value, group: GroupId) -> Option<String> {
    settings["policy"]["rooms"]
        .as_array()?
        .iter()
        .find(|room| room["group"] == json!(group))
        .and_then(|room| room["host"].as_str())
        .map(str::to_owned)
}

fn route_host(publication: &Value, group: GroupId) -> Option<String> {
    let rules = publication["policy"]["rules"].as_array()?;
    // Only advertise an exact, unrestricted join rule. Do not infer a public
    // hostname from Studio's own location or a machine's private port.
    rules.iter().enumerate().find_map(|(i, rule)| {
        let host = rule["when"]["host"].as_str()?;
        if host.is_empty()
            || host.contains('*')
            || rule["group"] != json!(group)
            || rule["selection"] == "deny"
            || rule["when"]
                .as_object()?
                .iter()
                .any(|(key, v)| match key.as_str() {
                    "host" => false,
                    "purpose" => !v.is_null() && v != "join",
                    "permissions" => v.as_array().is_some_and(|p| !p.is_empty()),
                    _ => !v.is_null(),
                })
            || rules[..i].iter().any(|prior| {
                prior["when"]["host"]
                    .as_str()
                    .is_none_or(|h| h == host || h.contains('*'))
            })
        {
            return None;
        }
        Some(host.to_owned())
    })
}

#[component]
fn Join(address: String) -> Element {
    let shared =
        try_consume_context::<Signal<JoinAddress>>().and_then(|value| value.read().0.clone());
    if shared.as_ref() == Some(&address) {
        return rsx! {};
    }
    rsx! { CopyField { label:"Players join at",value:address,compact:false } }
}

#[component]
fn Address(network: NetworkId, group: GroupId, queues: bool, routes: bool) -> Element {
    let session = use_context::<Session>();
    let mut address = use_resource(move || async move {
        let input = json!({"network_id":network});
        let client = (session.client)();
        if queues {
            match read(&client, "queue.settings.get", &input).await {
                Ok(settings) => {
                    if let Some(host) = join_host(&settings, group) {
                        return Ok::<_, ApiError>(Some(host));
                    }
                }
                Err(e) if matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => (),
                Err(e) => return Err(e),
            }
        }
        if routes {
            let rules = read(&client, "routing.policy.get", &input).await?;
            return Ok(route_host(&rules, group));
        }
        Ok(None)
    });
    let value = address.read();
    match value.as_ref() {
        Some(Ok(Some(host))) => {
            rsx! { Join { address:host.clone() } }
        }
        Some(Err(e)) if !matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => rsx! {
            Trouble { title:"Couldn’t check the join address",body:failure(e),on_retry:move |_| address.restart() }
        },
        _ => rsx! {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_the_selected_map_name_and_rejects_an_unverified_picture() {
        let map = Resolved {
            map: "court".into(),
            revision: "revision".into(),
        };
        let names = || {
            vec![
                MapName {
                    id: "other".into(),
                    name: "Island".into(),
                },
                MapName {
                    id: "court".into(),
                    name: "Courtyard".into(),
                },
            ]
        };
        let thumbnail = |bytes: &[u8]| Thumbnail {
            digest: blake3::hash(b"image").to_hex().to_string(),
            data_base64: STANDARD.encode(bytes),
        };
        let shown = preview(&map, thumbnail(b"image"), names())
            .unwrap()
            .unwrap();
        assert_eq!(shown.name, "Courtyard");
        assert!(
            preview(&map, thumbnail(b"image"), Vec::new())
                .unwrap()
                .is_none()
        );
        assert!(preview(&map, thumbnail(b"changed"), names()).is_err());
    }

    #[test]
    fn only_a_dedicated_unrestricted_address_is_advertised_for_this_server() {
        let group = GroupId::generate();
        let when = json!({"host":"play.example.invalid","permissions":[],"purpose":"join"});
        let route = json!({"when":when,"group":group,"selection":"lobby"});
        let mut data = json!({"policy":{"rules":[route]}});
        assert_eq!(
            route_host(&data, group).as_deref(),
            Some("play.example.invalid")
        );
        assert_eq!(route_host(&data, GroupId::generate()), None);
        data["policy"]["rules"][0]["when"]["permissions"] = json!(["team"]);
        assert_eq!(route_host(&data, group), None);
        data["policy"]["rules"] =
            json!([{"when":{"host":"*.example.invalid"},"selection":"deny"},route]);
        assert_eq!(route_host(&data, group), None);
        let rooms = json!({"policy":{"rooms":[{"group":group,"host":"game.example.invalid"}]}});
        assert_eq!(
            join_host(&rooms, group).as_deref(),
            Some("game.example.invalid")
        );
        assert_eq!(join_host(&rooms, GroupId::generate()), None);
    }
}
