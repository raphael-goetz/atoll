//! Java addresses come from the proxy, never from Studio's URL or a backend port.
//! The listener exists for this process lifetime only. Take both sets of
//! virtual hosts from a single store snapshot on every read.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use atoll_control::{
    Boundary, GetRoutingPolicy, GroupKind, ListGroups, Query, RoutingPublication,
    queues::{GetQueueSettings, QueuePolicy},
};
use atoll_routing::{Purpose, RouteRequest, Selection};
use atoll_store::Storage;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, Timestamp, access::Access};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Context, Operation, ReadOperation, Risk, WriteServices, context::needs_network};

/// The host supplies the bound Java socket after binding, including any port
/// chosen by the OS. An API without a local proxy has no such service.
#[derive(Clone)]
pub struct JavaListener {
    /// Network served by this proxy.
    pub network: NetworkId,
    /// The public Java listener, independent of the management listener.
    pub address: SocketAddr,
    /// Whether it checks accounts with Mojang. Without that, names prove nothing.
    pub accounts_checked: bool,
    /// How other computers get in, if this host can say so.
    pub friends: Option<Arc<Friends>>,
}

/// What the host knows about letting other computers join.
pub struct Friends {
    /// The private addresses of this machine now, IPv4 first. They can change
    /// while Atoll runs, so ask for every answer.
    pub home: fn() -> Vec<IpAddr>,
    /// Port where players on other computers load resource packs, unless
    /// another host has them.
    pub pack_port: Option<u16>,
    /// Command that starts this installation open to other computers.
    pub open: String,
    /// Command that keeps it to this computer.
    pub close: String,
}

impl Friends {
    /// What players in the home network type to join, now or once the
    /// listener is open to them.
    pub fn addresses(&self, java: SocketAddr) -> Vec<String> {
        self.reachable(java.ip())
            .into_iter()
            .map(|ip| shown((ip, java.port()).into()))
            .collect()
    }

    fn reachable(&self, bound: IpAddr) -> Vec<IpAddr> {
        if !bound.is_loopback() && !bound.is_unspecified() {
            return vec![bound];
        }
        let mut found = (self.home)();
        found.retain(|ip| ip.is_ipv4() || bound.is_ipv6());
        found
    }
}

pub(super) struct Join;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct JoinInput {}

#[derive(Serialize, JsonSchema)]
pub(super) struct JoinAddresses {
    /// Address to type in Java Multiplayer, absent without a known proxy.
    address: Option<String>,
    /// Bound Java port, including the default port when omitted from addresses.
    port: Option<u16>,
    /// The displayed address works only on the machine running Atoll.
    local_only: bool,
    /// The listener accepts players from other computers.
    open: bool,
    /// How players on other computers get in. Needs network.write.
    friends: Option<JoinFriends>,
    /// Exact virtual hosts, including the games' waiting rooms.
    hosts: Vec<JoinHost>,
    /// Who may join right now. The address works for nobody else.
    access: Access,
    // The address says where this machine is in its own network.
    #[serde(skip)]
    internal: bool,
}

#[derive(Serialize, JsonSchema)]
struct JoinFriends {
    /// Addresses of this machine in its home network, ready to type.
    addresses: Vec<String>,
    /// TCP ports that a router has to forward for players from elsewhere:
    /// Java first, then the resource packs.
    ports: Vec<u16>,
    /// Command that starts this installation open to other computers.
    open_command: String,
    /// Command that keeps it to this computer.
    close_command: String,
}

/// Lets its holder choose the listener, so also see where it is.
const MANAGE: &str = "network.write";

#[derive(Serialize, JsonSchema)]
struct JoinHost {
    /// Name sent by the Java client in its handshake.
    host: String,
    /// Copyable address, absent without a listener or a matching open route.
    address: Option<String>,
    /// The displayed address works only on the machine running Atoll.
    local_only: bool,
    /// A fixed server destination, if specified.
    group_id: Option<GroupId>,
    /// A fixed instance, if specified by the route.
    instance: Option<String>,
    /// Selection for a new player without special permissions.
    selection: Selection,
    /// Whether the name enters a game's waiting room.
    room: bool,
}

impl Operation for Join {
    type Input = JoinInput;
    type Output = JoinAddresses;
    const NAME: &'static str = "network.join";
    const SUMMARY: &'static str = "Show the address players use to join this network";
    const DESCRIPTION: &'static str = "Show the local Java proxy address, port and exact host names for games and other routes, and who may join. Addresses are absent when this host runs no proxy for the selected network. With network.write it also shows the addresses of this machine in its home network, and the commands that let other computers join or keep them out. Everybody else gets only the port of a listener on a private address. DNS and free places are not checked.";
    const CAPABILITY: &'static str = "network.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Join {
    fn read_grants(output: &JoinAddresses) -> &'static [&'static str] {
        if output.internal { &[MANAGE] } else { &[] }
    }

    async fn execute(&self, ctx: &Context, _: JoinInput) -> Result<JoinAddresses, ApiError> {
        let scope = super::boundary(ctx)?;
        let Boundary::Network(network_id) = scope else {
            return Err(needs_network(
                ApiError::new(
                    ErrorCode::Forbidden,
                    "Choose a network to see its join address",
                ),
                &ctx.principal,
            ));
        };
        let listener = ctx
            .service::<JavaListener>()
            .ok()
            .filter(|proxy| proxy.network == network_id)
            .cloned();
        let store = ctx.service::<WriteServices>()?.store.clone();
        let manages = ctx.principal.allows(MANAGE);
        tokio::task::spawn_blocking(move || {
            let (routes, queues, groups, access) = store.read(|tx| {
                Ok((
                    GetRoutingPolicy { network_id }.query(tx, scope)?,
                    GetQueueSettings { network_id }.query(tx, scope)?,
                    ListGroups { network_id }.query(tx, scope)?,
                    crate::access::load(tx, network_id)?
                        .at(Timestamp::now())
                        .access,
                ))
            })?;
            let lobbies = groups
                .into_iter()
                .filter(|listed| listed.group.kind == GroupKind::Lobby)
                .map(|listed| listed.group.id)
                .collect();
            let mut result =
                addresses(listener.as_ref(), routes, queues.policy, &lobbies, manages)?;
            result.access = access;
            Ok(result)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not read join addresses"))?
    }
}

fn shown(address: SocketAddr) -> String {
    match address {
        SocketAddr::V4(v4) => display(&v4.ip().to_string(), v4.port()),
        SocketAddr::V6(_) => address.to_string(),
    }
}

fn display(host: &str, port: u16) -> String {
    if port == 25565 {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    }
}

/// A specific address that is neither loopback nor reachable from the internet.
/// It tells more about the machine than a player outside could use.
fn internal(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            // 100.64.0.0/10 is shared between customers of one provider.
            v4.is_private() || v4.is_link_local() || (first == 100 && second & 0xc0 == 64)
        }
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

fn addresses(
    proxy: Option<&JavaListener>,
    routes: RoutingPublication,
    queues: QueuePolicy,
    lobbies: &BTreeSet<GroupId>,
    manages: bool,
) -> Result<JoinAddresses, ApiError> {
    let listener = proxy.map(|proxy| proxy.address);
    let friends = proxy
        .filter(|_| manages)
        .and_then(|proxy| proxy.friends.as_deref());
    let policy = routes.compile()?;
    let rules = routes.policy.rules;
    let matched_rule = |request: &RouteRequest| {
        let decision = policy.evaluate(request, &[], 0);
        rules
            .iter()
            .find(|r| Some(&r.name) == decision.matched_rule.as_ref())
    };
    let rooms: BTreeMap<_, _> = queues.rooms.iter().map(|r| (r.host.as_str(), r)).collect();
    // Wildcards and conditional rules still participate in the first-match
    // decision. A wildcard itself is never an address someone can type.
    let names: BTreeSet<_> = rules
        .iter()
        .filter_map(|r| r.when.host.as_deref())
        .filter(|name| !name.starts_with("*."))
        .map(|name| name.trim_end_matches('.').to_ascii_lowercase())
        .chain(rooms.keys().map(|name| (*name).to_owned()))
        .collect();
    let mut hosts = Vec::with_capacity(names.len());
    for host in names {
        let room = rooms.get(host.as_str());
        // A managed room uses the party route when it allocates a match.
        // Test its minimum start size, without simulating any real players.
        let mut request = RouteRequest {
            host: host.clone(),
            ..Default::default()
        };
        if let Some(room) = room {
            request.group = Some(room.group.to_string());
            request.purpose = if room.matchmaking.is_some() {
                request.party_size = room.minimum;
                Purpose::PartyMove
            } else {
                Purpose::QuickJoin
            };
        }
        let matched = matched_rule(&request);
        let target = matched.and_then(|rule| rule.group.as_deref());
        let group_id = room
            .map(|r| r.group)
            .or_else(|| target.and_then(|id| id.parse().ok()));
        let mut selection = matched.map_or(Selection::Deny, |rule| rule.selection);
        if room.is_some()
            && (selection == Selection::Lobby
                || (target.is_some() && target != request.group.as_deref()))
        {
            selection = Selection::Deny;
        }
        let localhost = host == "localhost"
            || host.ends_with(".localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        let address = listener
            .filter(|addr| {
                selection != Selection::Deny
                    && (!localhost || addr.ip().is_loopback() || addr.ip().is_unspecified())
            })
            .map(|addr| display(&host, addr.port()));
        hosts.push(JoinHost {
            host,
            address,
            local_only: localhost || listener.is_some_and(|addr| addr.ip().is_loopback()),
            group_id,
            instance: matched.and_then(|rule| rule.instance.clone()),
            selection,
            room: room.is_some(),
        });
    }

    let mut result = JoinAddresses {
        address: None,
        port: listener.map(|addr| addr.port()),
        local_only: false,
        open: listener.is_some_and(|addr| !addr.ip().is_loopback()),
        friends: listener.zip(friends).map(|(java, friends)| JoinFriends {
            addresses: friends.addresses(java),
            ports: [Some(java.port()), friends.pack_port]
                .into_iter()
                .flatten()
                .collect(),
            open_command: friends.open.clone(),
            close_command: friends.close.clone(),
        }),
        hosts,
        access: Access::default(),
        // The commands and addresses tell where this machine keeps its data
        // and where it is.
        internal: friends.is_some(),
    };
    if let Some(mut addr) = listener {
        // The owner put the rules in order, so their first public name counts.
        // Without a selection a rule prefers lobbies, unless it names another
        // server than one of them.
        let lobby = || {
            rules.iter().find_map(|rule| {
                let name = rule.when.host.as_deref()?.trim_end_matches('.');
                let host = result
                    .hosts
                    .iter()
                    .find(|host| host.host.eq_ignore_ascii_case(name))?;
                let lobby = match host.selection {
                    Selection::Lobby => true,
                    Selection::Auto => {
                        !host.room
                            && host.instance.is_none()
                            && host.group_id.is_none_or(|group| lobbies.contains(&group))
                    }
                    Selection::Game | Selection::Deny => false,
                };
                host.address.clone().filter(|_| lobby && !host.local_only)
            })
        };
        if !addr.ip().is_loopback()
            && let Some(lobby) = lobby()
        {
            result.address = Some(lobby);
        } else {
            // A wildcard bind tells us no public DNS name. People who manage
            // the network see where it is at home. Everybody else gets a
            // working local address instead of 0.0.0.0.
            if addr.ip().is_unspecified() {
                let home = friends.and_then(|f| f.reachable(addr.ip()).into_iter().next());
                addr.set_ip(if let Some(home) = home {
                    home
                } else if addr.is_ipv4() {
                    Ipv4Addr::LOCALHOST.into()
                } else {
                    Ipv6Addr::LOCALHOST.into()
                });
            }
            // An allowlist of named hosts may deliberately close the bare
            // listener address. Apply the same first-match decision to it.
            let request = RouteRequest {
                host: addr.ip().to_string(),
                ..Default::default()
            };
            if matched_rule(&request).is_some_and(|rule| rule.selection != Selection::Deny) {
                if internal(addr.ip()) {
                    if !manages {
                        return Ok(result);
                    }
                    result.internal = true;
                }
                result.local_only = addr.ip().is_loopback();
                result.address = Some(shown(addr));
            }
        }
    }
    Ok(result)
}
