//! A single trusted network, catalog and address for Studio and Java.
//! A server that follows Kraken content offers its own release's pack. An
//! explicit lobby offer replaces that pack on the bundled lobby, never the
//! release of routing or content.
use std::{net::SocketAddr, sync::Arc};

use atoll_api::{Api, PackObservations, PublicBaseUrl, packs::PackLimits};
use atoll_pack::{compiler::Target, host::PackHost};
use atoll_proxy::packs::{Change, PackConfig};
use atoll_store::Store;
use atoll_types::{ApiError, ReleaseId};
use clap::ArgMatches;

use super::{Seed, invalid, unavailable};

fn address(
    args: &ArgMatches,
    public: SocketAddr,
    origin: &str,
) -> Result<Option<PublicBaseUrl>, ApiError> {
    if let Some(base) = args.get_one::<PublicBaseUrl>("pack-base-url") {
        return Ok(Some(base.clone()));
    }
    if public.ip().is_loopback() {
        return Ok(Some(origin.parse()?));
    }
    if args.contains_id("lobby-pack") {
        return Err(invalid(
            "Set --pack-base-url to a reachable pack host for remote players",
        ));
    }
    // Never advertise this machine's private API listener to remote clients.
    Ok(None)
}

pub(super) async fn configure(
    args: &ArgMatches,
    service: Api,
    store: &Store,
    seed: &Seed,
    public: SocketAddr,
    origin: &str,
) -> Result<(Api, Option<PackConfig>), ApiError> {
    let Some(base) = address(args, public, origin)? else {
        return Ok((service, None));
    };
    let scope = format!("network:{}", seed.network_id);
    let host = PackHost::new(store.clone());
    let lobby = args.get_one::<ReleaseId>("lobby-pack").copied();
    if let Some(release) = lobby {
        let catalog = host.clone();
        let network = scope.clone();
        tokio::task::spawn_blocking(move || catalog.get(&network, release, Target::Java26_4_1))
            .await
            .map_err(|_| unavailable("Pack lookup worker stopped"))??;
        tracing::warn!(
            %release,
            "--lobby-pack is set: the lobby offers this pack, and packs of published content are not offered there"
        );
    }
    let observations = PackObservations::new(seed.network_id);
    let service = service
        .with_pack_host(base.clone(), PackLimits::default())
        .with_pack_observations(observations.clone());
    let mut config = PackConfig::new(host, scope, base);
    let (catalog, network) = (store.clone(), seed.network_id);
    config.packless = Some(Arc::new(move |release| {
        atoll_ops::follow::needs_pack(&catalog, network, release).is_ok_and(|needed| !needed)
    }));
    config.lobby_pack = lobby.map(|id| (seed.group_id, id));
    config.observe = Some(Arc::new(move |event| match event.change {
        Change::Action(action) => observations.action(event.offer, action),
        Change::Response(push, response) => observations.response(event.offer, push, response),
        Change::Resume => {}
    }));
    Ok((service, Some(config)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::up::command;

    #[test]
    fn loopback_or_explicit_download_origin_only() -> anyhow::Result<()> {
        let local = "127.0.0.1:25565".parse()?;
        let remote = "0.0.0.0:25565".parse()?;
        let origin = "http://127.0.0.1:34121";
        let defaults = command().try_get_matches_from(["up"])?;
        assert_eq!(address(&defaults, local, origin)?, Some(origin.parse()?));
        assert_eq!(address(&defaults, remote, origin)?, None);
        let id = ReleaseId::generate().to_string();
        let pinned = command().try_get_matches_from(["up", "--lobby-pack", &id])?;
        assert!(address(&pinned, remote, origin).is_err());
        let base = "https://packs.example.org/static";
        let flags =
            command().try_get_matches_from(["up", "--lobby-pack", &id, "--pack-base-url", base])?;
        for listener in [local, remote] {
            assert_eq!(address(&flags, listener, origin)?, Some(base.parse()?));
        }
        assert!(
            command()
                .try_get_matches_from(["up", "--pack-base-url", "https://user@packs.example.org"])
                .is_err()
        );
        Ok(())
    }
}
