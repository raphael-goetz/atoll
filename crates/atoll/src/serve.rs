//! Management listener. Plain HTTP is restricted to loopback.

use std::{
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_ops::Registry;
use atoll_types::{ApiError, ErrorCode};
use axum_server::tls_rustls::RustlsConfig;
use clap::{ArgMatches, Command, arg, value_parser};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::Value;
use tokio::net::TcpListener;
use url::Url;

use crate::{bootstrap, invalid, studio};

pub(super) fn command() -> Command {
    Command::new("api")
        .about("Manage the HTTP and WebSocket API")
        .subcommand_required(true)
        .subcommand(
            Command::new("serve")
                .about("Serve the operation registry. Remote listeners require TLS")
                .arg(bootstrap::data_dir())
                .arg(arg!(--mcp "Enable scoped Streamable HTTP MCP at /v1/mcp"))
                .arg(
                    arg!(--listen <ADDRESS> "Listen on a socket address (default loopback port 8080)")
                        .value_parser(value_parser!(SocketAddr)),
                )
                .arg(arg!(--origin <ORIGIN> "Trusted browser origin (defaults to the listener origin)"))
                .arg(
                    arg!(--"studio-dir" <PATH> "Serve this Studio bundle instead of the embedded bundle or target/studio")
                        .value_parser(value_parser!(PathBuf)),
                )
                .arg(
                    arg!(--"tls-cert" <PATH> "PEM certificate chain")
                        .value_parser(value_parser!(PathBuf))
                        .requires("tls-key"),
                )
                .arg(
                    arg!(--"tls-key" <PATH> "PEM private key")
                        .value_parser(value_parser!(PathBuf))
                        .requires("tls-cert"),
                ),
        )
}

fn tls_config(args: &ArgMatches, listen: SocketAddr) -> Result<Option<RustlsConfig>, ApiError> {
    let (Some(cert), Some(key)) = (
        args.get_one::<PathBuf>("tls-cert"),
        args.get_one::<PathBuf>("tls-key"),
    ) else {
        return if listen.ip().is_loopback() {
            Ok(None)
        } else {
            Err(invalid(
                "Non-loopback listeners require --tls-cert and --tls-key",
            ))
        };
    };
    let cert_error = |_| invalid("Cannot read the TLS certificate chain");
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(cert_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(cert_error)?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|_| invalid("Cannot read the TLS key"))?;
    // The full workspace can enable both rustls providers. Select one here
    // without changing the provider used by any other service in this process.
    let config =
        ServerConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid("No usable TLS versions"))?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(|_| invalid("Invalid TLS certificate or key"))?;
    Ok(Some(RustlsConfig::from_config(config.into())))
}

pub(super) fn origin(raw: &str, tls: bool) -> Result<String, ApiError> {
    let url = Url::parse(raw).map_err(|_| invalid("Invalid browser origin"))?;
    if !(url.scheme() == "https" || (!tls && url.scheme() == "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "Supply a trusted origin with scheme, host and optional port",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

pub(super) async fn run(registry: Registry, args: &ArgMatches) -> Result<Value, ApiError> {
    let address = args
        .get_one::<SocketAddr>("listen")
        .copied()
        .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, 8080)));
    let tls = tls_config(args, address)?;
    let store = bootstrap::open_store(args)?;
    let failed = |_| ApiError::new(ErrorCode::Unavailable, "Cannot serve the API listener");
    let listener = TcpListener::bind(address).await.map_err(failed)?;
    let address = listener.local_addr().map_err(failed)?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    let browser_origin = origin(
        args.get_one::<String>("origin")
            .map_or(&format!("{scheme}://{address}"), String::as_str),
        tls.is_some(),
    )?;
    let auth = Authenticator::new(store.clone());
    let registry = Arc::new(registry);
    let games = crate::games::lab(&store)?;
    let mut api = Api::new(registry.clone(), store.clone())
        .with_games(games.clone())
        .with_authenticator(auth.clone())
        .with_origin(browser_origin.clone());
    if args.get_flag("mcp") {
        api = api.with_mcp(address, tls.is_some())?;
    }
    let studio = studio::load(
        browser_origin,
        args.get_one::<PathBuf>("studio-dir").map(PathBuf::as_path),
    )?;
    let service = studio(api.router()).into_make_service_with_connect_info::<SocketAddr>();
    // Let launchers discover a kernel-assigned port without parsing log output.
    {
        let mut out = io::stdout().lock();
        if args.get_flag("json") {
            let ready = serde_json::json!({"port": address.port(), "tls": tls.is_some()});
            writeln!(out, "{ready}").map_err(failed)?;
        } else {
            writeln!(out, "Serving the {scheme} API on port {}", address.port()).map_err(failed)?;
        }
        out.flush().map_err(failed)?;
    }
    let serve = async move {
        if let Some(config) = tls {
            axum_server::from_tcp_rustls(listener.into_std()?, config)?
                .serve(service)
                .await
        } else {
            axum::serve(listener, service).await
        }
    };
    tokio::select! {
        result = serve => result.map_err(failed)?,
        () = autoscale(store.clone()) => return Err(ApiError::new(ErrorCode::Unavailable, "Scaling worker stopped")),
        () = rollouts(&registry, auth.clone()) => return Err(ApiError::new(ErrorCode::Unavailable, "Rollout worker stopped")),
        () = atoll_auth::players::menus::run_clicks(&registry, auth.clone()) => return Err(ApiError::new(ErrorCode::Unavailable, "Menu click worker stopped")),
        result = registry.clone().run_jobs(store, move |owner| Ok(auth.job_context(owner)?.with_service(games.clone()))) => result?,
    }
    Ok(Value::Null)
}

/// Advance only already approved deployments. Retry a changed plan on
/// the next pass and report each blocked group once until it recovers.
pub(super) async fn rollouts(registry: &Registry, auth: Authenticator) {
    let context = auth.context(atoll_ops::Principal::new(
        "rollout-controller",
        // Following content republishes the existing template's grants.
        ["network.write", "secrets.manage"],
    ));
    let mut previous = std::collections::BTreeSet::new();
    let mut gates = atoll_ops::environments::Gates::default();
    if let Err(error) = atoll_ops::environments::sync(&context).await {
        tracing::warn!(code=?error.code, "Cannot open content environments for existing deployment environments");
    }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        // A gate on a content release must not wait for a decision forever.
        if let Err(error) = gates.pass(&context).await {
            tracing::warn!(code=?error.code, "Content rollout pass failed, retrying");
        }
        // Groups that follow a Kraken environment get its current release
        // as a new revision and a rolling deploy, which the pass below drives.
        match atoll_ops::follow::follow_content(registry, &context).await {
            Ok(errors) => {
                for (id, error) in &errors {
                    tracing::warn!(group=%id, code=?error.code, "Content release not followed, inspect group.get");
                }
            }
            Err(error) => tracing::warn!(code=?error.code, "Content follow pass failed, retrying"),
        }
        match atoll_ops::control::advance_rollouts(registry, &context).await {
            Ok(errors) => {
                for (id, error) in &errors {
                    if !previous.contains(id) {
                        tracing::warn!(group=%id, code=?error.code, "Rollout deferred, inspect group.get");
                    }
                }
                previous = errors.into_keys().collect();
            }
            Err(error) => tracing::warn!(code=?error.code, "Rollout pass failed, retrying"),
        }
    }
}

/// Only the process owning the embedded store runs the replica controller.
/// A placement failure in one group cannot stop the API or another group.
pub(super) async fn autoscale(store: atoll_store::Store) {
    let mut previous = std::collections::BTreeSet::new();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let worker = store.clone();
        let pass = tokio::task::spawn_blocking(move || {
            let now = atoll_types::Timestamp::now();
            if atoll_control::expire_console(&worker, now).is_err() {
                tracing::warn!("Console text expiration failed, retrying");
            }
            atoll_control::scaling::run_once(&worker, now)
        })
        .await;
        match pass {
            Ok(Ok(errors)) => {
                for (id, error) in &errors {
                    if !previous.contains(id) {
                        tracing::warn!(group=%id, code=?error.code, "Scaling deferred, inspect group.scaling.plan");
                    }
                }
                previous = errors.into_keys().collect();
            }
            _ => tracing::warn!("Scaling pass failed, retrying"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_listeners_require_a_certificate_and_key() {
        let args = command().try_get_matches_from(["api", "serve"]).unwrap();
        let args = args.subcommand_matches("serve").unwrap();
        assert!(tls_config(args, (Ipv4Addr::UNSPECIFIED, 8080).into()).is_err());
        assert!(
            tls_config(args, (Ipv4Addr::LOCALHOST, 8080).into())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn origins_are_normalized_and_reject_paths_and_downgrades() {
        assert_eq!(
            origin("https://example.test:443/", true).unwrap(),
            "https://example.test"
        );
        assert!(origin("https://example.test/app", true).is_err());
        assert!(origin("http://example.test", true).is_err());
        assert!(origin("null", false).is_err());
    }
}
