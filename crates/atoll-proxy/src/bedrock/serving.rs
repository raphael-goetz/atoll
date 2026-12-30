//! Drive signaling beside the Java accept loop. A slow key lookup, a bad port
//! or a settings change must not block an existing session of either edition.

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use atoll_nethernet::{Session, SocketPool};
use atoll_ops::bedrock::Host;
use atoll_types::bedrock::BedrockSettings;
use tokio::{
    net::TcpListener,
    sync::{mpsc, watch},
    time::sleep,
};

use super::{BedrockConfig, BedrockListener, Login, rejoin::Returns};
use crate::{Proxy, ProxyError};

type Ready = (Arc<Session>, SocketAddr, Login);

pub(crate) enum Source {
    Configured(BedrockConfig),
    Fixed(BedrockListener),
    Managed(Host, PathBuf),
}

impl Proxy {
    /// Follow the network's committed Bedrock settings on the bundled proxy.
    pub async fn serve_managed_bedrock(
        self,
        java: TcpListener,
        host: Host,
        key: PathBuf,
    ) -> Result<(), ProxyError> {
        self.serve_listeners(java, Some(Source::Managed(host, key)))
            .await
    }
}

impl Source {
    pub(crate) async fn serve(self, proxy: &Proxy, send: mpsc::Sender<Ready>) {
        let (host, key) = match self {
            Self::Configured(config) => {
                while !proxy.switches.draining() {
                    match proxy.bind_bedrock(config.clone()).await {
                        Ok(listener) => {
                            admit(&listener, proxy, &send).await;
                            listener.transport.retire().await;
                            return;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Bedrock unavailable, retrying in five seconds");
                            sleep(Duration::from_secs(5)).await;
                        }
                    }
                }
                return;
            }
            Self::Fixed(listener) => {
                admit(&listener, proxy, &send).await;
                listener.transport.retire().await;
                return;
            }
            Self::Managed(host, key) => (host, key),
        };
        let mut changes = host.subscribe();
        let mut pool: Option<SocketPool> = None;
        // A live player keeps its route table alive across an off/on cycle.
        // The idle listener owns neither the table nor its expiry task.
        let mut previous = std::sync::Weak::<Returns>::new();
        let mut endpoint = None;
        loop {
            let settings = changes.borrow_and_update().clone();
            if proxy.switches.draining() {
                host.report(
                    &settings,
                    Err("The proxy is closing. New players cannot join."),
                );
                return;
            }
            if !settings.enabled {
                host.report(&settings, Ok(()));
                // Re-enabling while a player is still connected must reuse
                // the same UDP routes and peer budget. Drop both once idle.
                if let Some(active) = &mut pool {
                    tokio::select! {
                        () = active.wait_until_idle() => pool = None,
                        changed = changes.changed() => {
                            if changed.is_err() { return; }
                            continue;
                        }
                    }
                }
                if changes.changed().await.is_err() {
                    return;
                }
                continue;
            }

            // Enabling Bedrock explicitly opens the LAN for checked players,
            // independently of where Java and the management API listen.
            let online = proxy.config.online_mode;
            let config = BedrockConfig {
                listen: (
                    if online {
                        Ipv4Addr::UNSPECIFIED
                    } else {
                        Ipv4Addr::LOCALHOST
                    },
                    settings.port,
                )
                    .into(),
                external_ip: settings.public_address.filter(|_| online).map(Into::into),
                username_prefix: settings.name_mark.clone(),
                identity_key: key.clone(),
            };
            let address = (config.listen, config.external_ip);
            let active = pool.get_or_insert_with(|| {
                let mut pool = SocketPool::for_connections(proxy.config.max_connections);
                pool.observe(super::reporter(Some(host.clone())));
                pool
            });
            let bound = tokio::select! {
                biased;
                _ = changes.changed() => continue,
                result = proxy.bind_in(config, active) => result,
            };
            let mut listener = match bound {
                Ok(listener) => listener,
                Err(error) => {
                    let reason = match &error {
                        ProxyError::Io(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                            "The Bedrock port is in use. Choose another port for both TCP and UDP."
                        }
                        ProxyError::Io(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                            "The Bedrock identity key is damaged. Restore it from a backup."
                        }
                        ProxyError::Refused(_) => {
                            "Xbox sign-in is unavailable. Check this computer’s internet connection."
                        }
                        _ => {
                            "Could not open Bedrock. Check the port and access to the identity key."
                        }
                    };
                    host.report(&settings, Err(reason));
                    tracing::warn!(reason, "Bedrock listener unavailable");
                    tokio::select! {
                        _ = changes.changed() => {}
                        () = sleep(Duration::from_secs(5)) => {}
                    }
                    continue;
                }
            };
            if endpoint == Some(address)
                && let Some(routes) = previous.upgrade()
            {
                routes.set_open(true);
                listener.returns = routes;
            }
            host.report(&settings, Ok(()));
            tokio::select! {
                biased;
                () = endpoint_changed(&mut changes, &settings, online, &host, &listener.prefix) => {}
                () = admit(&listener, proxy, &send) => {
                    listener.returns.set_open(false);
                    host.report(&changes.borrow(), Err("The proxy is closing. New players cannot join."));
                    listener.transport.retire().await;
                    return;
                }
            }
            listener.returns.set_open(false);
            previous = Arc::downgrade(&listener.returns);
            endpoint = Some(address);
            listener.transport.retire().await;
        }
    }
}

// A name change affects future logins only. Keep the same sockets, outstanding
// offers, key refresh task and one-use return routes for this endpoint.
pub(super) async fn endpoint_changed(
    changes: &mut watch::Receiver<BedrockSettings>,
    bound: &BedrockSettings,
    online: bool,
    host: &Host,
    prefix: &watch::Sender<String>,
) {
    while changes.changed().await.is_ok() {
        let next = changes.borrow_and_update().clone();
        if !next.enabled
            || next.port != bound.port
            || (online && next.public_address != bound.public_address)
            || !atoll_wire::bedrock::login::valid_prefix(&next.name_mark)
        {
            return;
        }
        prefix.send_replace(next.name_mark.clone());
        host.report(&next, Ok(()));
    }
}

async fn admit(listener: &BedrockListener, proxy: &Proxy, send: &mpsc::Sender<Ready>) {
    let shutdown = async {
        while !proxy.switches.draining() {
            sleep(Duration::from_secs(1)).await;
        }
        listener.drain();
    };
    let accept = async {
        while let Some((session, address)) = listener.accept().await {
            if send
                .send((session, address, listener.login()))
                .await
                .is_err()
            {
                return;
            }
        }
    };
    tokio::select! {
        () = listener.maintain() => {}
        () = shutdown => {}
        () = accept => {}
    }
}
