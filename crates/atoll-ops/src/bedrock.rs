//! Network-scoped Bedrock admissions. Store only desired state. The local
//! listener reports its actual sockets and a bounded, anonymous failure log.

use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex, PoisonError},
};

use atoll_control::Boundary;
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    bedrock::{BedrockSettings, BedrockView, JoinFailure, SetBedrock},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices,
};

const SETTINGS: Table<NetworkId, BedrockSettings> = Table::new("network.bedrock", 1);

#[derive(Default)]
struct Observed {
    applied: Option<(BedrockSettings, Result<(), &'static str>)>,
    failures: VecDeque<JoinFailure>,
}

/// Shared by the management host and its bundled proxy, never stored in a plan.
#[derive(Clone)]
pub struct Host {
    network: NetworkId,
    checked: bool,
    home: fn() -> Vec<IpAddr>,
    desired: watch::Sender<BedrockSettings>,
    observed: Arc<Mutex<Observed>>,
}

impl Host {
    /// Start closed until the first committed snapshot has been read.
    pub fn new(network: NetworkId, checked: bool, home: fn() -> Vec<IpAddr>) -> Self {
        Self {
            network,
            checked,
            home,
            desired: watch::Sender::new(BedrockSettings::default()),
            observed: Arc::default(),
        }
    }

    /// Reconcile after subscribing and after every relevant commit or event gap.
    pub fn refresh(&self, store: &Store) -> Result<(), ApiError> {
        let saved = store.read(|tx| Ok(load(tx, self.network)?))?;
        self.desired.send_if_modified(|previous| {
            if *previous == saved {
                return false;
            }
            *previous = saved;
            true
        });
        Ok(())
    }

    /// Subscribe before inspecting the current value.
    pub fn subscribe(&self) -> watch::Receiver<BedrockSettings> {
        self.desired.subscribe()
    }

    /// Report a successful bind of both sockets or a safe explanation.
    pub fn report(&self, settings: &BedrockSettings, status: Result<(), &'static str>) {
        let mut state = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        state.applied = Some((settings.clone(), status));
    }

    /// Record only server-selected explanations. Never include a client field.
    pub fn failed(&self, reason: &'static str) {
        let mut state = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
        state.failures.truncate(7);
        state.failures.push_front(JoinFailure {
            at: Timestamp::now(),
            reason: reason.into(),
        });
    }

    fn observe(&self, view: &mut BedrockView) {
        view.accounts_checked = Some(self.checked);
        let status = {
            let state = self.observed.lock().unwrap_or_else(PoisonError::into_inner);
            view.failures.extend(state.failures.iter().cloned());
            state
                .applied
                .as_ref()
                .and_then(|(saved, status)| (*saved == view.settings).then_some(*status))
        };
        if !view.settings.enabled {
            return;
        }
        view.status = match status {
            None => "Starting the Bedrock listener.".into(),
            Some(Err(message)) => message.into(),
            Some(Ok(())) => {
                view.listening = true;
                if !self.checked {
                    view.addresses.push(Ipv4Addr::LOCALHOST);
                    "Only this computer can join because account checks are off.".into()
                } else if let Some(ip) = view.settings.public_address {
                    view.addresses.push(ip);
                    "Listening on TCP and UDP. The router and firewall have not been checked."
                        .into()
                } else {
                    view.addresses = (self.home)()
                        .into_iter()
                        .filter_map(|ip| match ip {
                            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
                            _ => None,
                        })
                        .collect();
                    if view.addresses.is_empty() {
                        "Listening, but no local IPv4 address was found. Check your network connection.".into()
                    } else {
                        "Listening on TCP and UDP. Try this address on the same Wi-Fi. The firewall has not been checked.".into()
                    }
                }
            }
        };
    }
}

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    match crate::control::boundary(ctx)? {
        Boundary::Network(id) => Ok(id),
        _ => Err(ApiError::new(
            ErrorCode::Forbidden,
            "Choose a network to manage Bedrock.",
        )),
    }
}

fn load(tx: &impl ReadTransaction, network: NetworkId) -> Result<BedrockSettings, ApiError> {
    Ok(tx
        .get(SETTINGS, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

fn change(mut next: BedrockSettings, input: &SetBedrock) -> Result<BedrockSettings, ApiError> {
    let invalid = |message| ApiError::new(ErrorCode::InvalidInput, message);
    next.enabled = input.enabled;
    if let Some(port) = input.port {
        if port == 0 {
            return Err(invalid("Choose a port from 1 to 65535."));
        }
        next.port = port;
    }
    if let Some(mark) = &input.name_mark {
        if !matches!(mark.as_str(), "." | "!" | "~" | "+" | "-") {
            return Err(invalid("Choose a name mark from . ! ~ + or -."));
        }
        next.name_mark.clone_from(mark);
    }
    if let Some(address) = &input.public_address {
        next.public_address = match address.trim() {
            "" => None,
            ip => Some(
                ip.parse::<Ipv4Addr>()
                    .ok()
                    .filter(|ip| {
                        !ip.is_unspecified()
                            && !ip.is_loopback()
                            && !ip.is_multicast()
                            && !ip.is_broadcast()
                            && !ip.is_link_local()
                            && !ip.is_private()
                    })
                    .ok_or_else(|| {
                        invalid("Enter a public IPv4 address without a port, or leave it empty.")
                    })?,
            ),
        };
    }
    Ok(next)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

struct Get;
struct Set;

impl Operation for Get {
    type Input = Empty;
    type Output = BedrockView;
    const NAME: &'static str = "network.bedrock.get";
    const SUMMARY: &'static str = "Show how Bedrock players can join";
    const DESCRIPTION: &'static str = "Read the saved Bedrock setting, local listener status, addresses to share and up to eight recent failed attempts. Requires network.write because addresses can identify a private network.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<BedrockView, ApiError> {
        let id = network(ctx)?;
        let host = ctx
            .service::<Host>()
            .ok()
            .filter(|host| host.network == id)
            .cloned();
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            let settings = store.read(|tx| Ok(load(tx, id)?))?;
            let mut view = BedrockView {
                status: if settings.enabled {
                    "This host has no local Bedrock listener."
                } else {
                    "Bedrock is off."
                }
                .into(),
                settings,
                addresses: Vec::new(),
                accounts_checked: None,
                failures: Vec::new(),
                listening: false,
            };
            if let Some(host) = host {
                host.observe(&mut view);
            }
            Ok(view)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not read the Bedrock setting."))?
    }
}

impl Operation for Set {
    type Input = SetBedrock;
    type Output = BedrockSettings;
    const NAME: &'static str = "network.bedrock.set";
    const SUMMARY: &'static str = "Let Bedrock players join this network";
    const DESCRIPTION: &'static str = "Enable or stop new Bedrock connections on the bundled proxy. Checked accounts can join from other computers. Offline development stays on this computer. Omitted port, name mark and public address keep their values. Players already connected stay online.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Set {
    const HUMAN_CONFIRMATION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &SetBedrock,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let id = network(ctx)?;
        let before = load(tx, id)?;
        let next = change(before.clone(), input)?;
        Ok(Preview {
            observed: json!(before),
            impact: Impact {
                resources: vec![id.to_string()],
                changes: json!({"enabled": next.enabled, "port": next.port, "name_mark": next.name_mark, "public_address_changed": next.public_address != before.public_address}),
                warnings: if next.enabled && !before.enabled {
                    vec!["Checked accounts can join from other computers over TCP and UDP.".into()]
                } else {
                    Vec::new()
                },
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: SetBedrock,
        tx: &mut WriteTx,
    ) -> Result<BedrockSettings, ApiError> {
        let id = network(ctx)?;
        let next = change(load(tx, id)?, &input)?;
        tx.put(SETTINGS, &id, &next, None)?;
        Ok(next)
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
    registry.register_mutation(Set)
}
