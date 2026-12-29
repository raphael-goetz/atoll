use std::{sync::Arc, time::Duration};

use atoll_observe::{Counter, Gauge, Histogram, LATENCY_BUCKETS_SECONDS, MetricError, Registry};
use atoll_routing::{RoutingMetrics, seats::SeatMetrics};

use crate::{Proxy, ProxyError};

/// The time of writing, for the end of the stats file. A reader divides by the
/// time between two files, not between two reads.
fn written() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "# TYPE atoll_stats_written_seconds gauge\natoll_stats_written_seconds {:.3}\n",
        now.as_secs_f64()
    )
}

/// The whole stats file: the proxy's counters, those of the wire and the time.
fn stats(registry: &Registry) -> String {
    let wire = atoll_wire::stats::snapshot().render_prometheus();
    format!("{}{wire}{}", registry.render_prometheus(), written())
}

impl Proxy {
    /// With `ATOLL_STATS_FILE` set, publish the local proxy and wire counters
    /// twice a second for a benchmark of the standalone or integrated host.
    pub fn export_stats(&self) {
        let Some(path) = std::env::var_os("ATOLL_STATS_FILE").map(std::path::PathBuf::from) else {
            return;
        };
        let registry = self.metrics();
        tokio::spawn(async move {
            let staging = path.with_extension("tmp");
            let mut every = tokio::time::interval(Duration::from_millis(500));
            loop {
                every.tick().await;
                let written = std::fs::write(&staging, stats(&registry))
                    .and_then(|()| std::fs::rename(&staging, &path));
                if written.is_err() {
                    tracing::warn!("Could not write the stats file");
                }
            }
        });
    }
}

pub(crate) struct Traffic {
    pub(crate) inbound: Counter,
    pub(crate) outbound: Counter,
    pub(crate) inbound_packets: Counter,
    pub(crate) outbound_packets: Counter,
}

pub(crate) struct Metrics {
    pub(crate) sanctions: Enforcement,
    pub(crate) registry: Arc<Registry>,
    pub(crate) client: Traffic,
    pub(crate) backend: Traffic,
    pub(crate) connections: Counter,
    pub(crate) logins: Counter,
    pub(crate) compressed_backends: Counter,
    pub(crate) switches: Counter,
    pub(crate) switch_failures: Counter,
    pub(crate) fallbacks: Counter,
    pub(crate) limbo: Gauge,
    pub(crate) retries: Counter,
    pub(crate) queue_length: Gauge,
    pub(crate) queue_age: Gauge,
    pub(crate) queue_connecting: Gauge,
    pub(crate) queue_releases: Counter,
    pub(crate) routing: RoutingMetrics,
    pub(crate) seats: SeatMetrics,
    latency: Histogram,
    version: Counter,
    auth: Counter,
    unavailable: Counter,
    protocol: Counter,
    timeout: Counter,
    overload: Counter,
    denied: Counter,
    io: Counter,
}

#[derive(Clone)]
pub(crate) struct Enforcement {
    pub(crate) lag: Gauge,
    pub(crate) age: Gauge,
    pub(crate) synchronized: Gauge,
    pub(crate) latency: Histogram,
}

impl Metrics {
    pub(crate) fn new() -> Result<Self, MetricError> {
        let mut registry = Registry::default();
        let limbo = registry.gauge("atoll_proxy_limbo_players")?;
        limbo.set(0.0);
        Ok(Self {
            routing: RoutingMetrics::new(&mut registry)?,
            seats: SeatMetrics::new(&mut registry)?,
            sanctions: Enforcement {
                lag: registry.gauge("atoll_proxy_sanction_feed_lag")?,
                age: registry.gauge("atoll_proxy_sanction_cache_age_seconds")?,
                synchronized: registry.gauge("atoll_proxy_sanction_synchronized")?,
                latency: registry.histogram(
                    "atoll_proxy_sanction_disconnect_seconds",
                    LATENCY_BUCKETS_SECONDS,
                )?,
            },
            switches: registry.counter("atoll_proxy_switches_total")?,
            switch_failures: registry.counter("atoll_proxy_switch_failures_total")?,
            fallbacks: registry.counter("atoll_proxy_fallbacks_total")?,
            queue_length: registry.gauge("atoll_proxy_queue_players")?,
            queue_age: registry.gauge("atoll_proxy_queue_oldest_seconds")?,
            queue_connecting: registry.gauge("atoll_proxy_queue_connecting")?,
            queue_releases: registry.counter("atoll_proxy_queue_releases_total")?,
            retries: registry.counter("atoll_proxy_limbo_retries_total")?,
            limbo,
            client: Traffic {
                inbound: registry.counter("atoll_proxy_client_bytes_in_total")?,
                outbound: registry.counter("atoll_proxy_client_bytes_out_total")?,
                inbound_packets: registry.counter("atoll_proxy_client_packets_in_total")?,
                outbound_packets: registry.counter("atoll_proxy_client_packets_out_total")?,
            },
            backend: Traffic {
                inbound: registry.counter("atoll_proxy_backend_bytes_in_total")?,
                outbound: registry.counter("atoll_proxy_backend_bytes_out_total")?,
                inbound_packets: registry.counter("atoll_proxy_backend_packets_in_total")?,
                outbound_packets: registry.counter("atoll_proxy_backend_packets_out_total")?,
            },
            connections: registry.counter("atoll_proxy_connections_total")?,
            logins: registry.counter("atoll_proxy_logins_total")?,
            compressed_backends: registry.counter("atoll_proxy_compressed_backend_logins_total")?,
            latency: registry.histogram("atoll_proxy_login_seconds", LATENCY_BUCKETS_SECONDS)?,
            version: registry.counter("atoll_proxy_failures_version_total")?,
            auth: registry.counter("atoll_proxy_failures_auth_total")?,
            unavailable: registry.counter("atoll_proxy_failures_backend_total")?,
            protocol: registry.counter("atoll_proxy_failures_protocol_total")?,
            timeout: registry.counter("atoll_proxy_failures_timeout_total")?,
            overload: registry.counter("atoll_proxy_failures_limit_total")?,
            denied: registry.counter("atoll_proxy_failures_denied_total")?,
            io: registry.counter("atoll_proxy_failures_io_total")?,
            registry: Arc::new(registry),
        })
    }

    pub(crate) fn joined(&self, elapsed: Duration) {
        self.logins.increment(1);
        if self.latency.observe(elapsed.as_secs_f64()).is_err() {
            tracing::warn!("Login latency observation rejected");
        }
        tracing::debug!(elapsed_ms = elapsed.as_millis(), "Entered play");
    }

    pub(crate) fn failure(&self, error: &ProxyError) {
        let (counter, reason) = match error {
            ProxyError::Version => (&self.version, "version"),
            ProxyError::Auth(_) => (&self.auth, "auth"),
            ProxyError::Backend | ProxyError::Full => (&self.unavailable, "backend"),
            ProxyError::PackUnavailable | ProxyError::PackHeld => (&self.unavailable, "packs"),
            ProxyError::Timeout => (&self.timeout, "timeout"),
            ProxyError::Limit => (&self.overload, "limit"),
            ProxyError::Refused(_) | ProxyError::Restricted(_) | ProxyError::Denied => {
                (&self.denied, "denied")
            }
            ProxyError::Cache | ProxyError::Unverified => (&self.unavailable, "sanctions"),
            ProxyError::Io(_) | ProxyError::Wire(atoll_wire::WireError::Io(_)) => (&self.io, "io"),
            _ => (&self.protocol, "protocol"),
        };
        counter.increment(1);
        tracing::debug!(reason, %error, "Proxy connection refused or closed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stats_file_ends_with_the_time_of_writing() {
        let text = stats(&Registry::default());
        let last = text.lines().last().unwrap();
        let (name, seconds) = last.split_once(' ').unwrap();
        assert_eq!(name, "atoll_stats_written_seconds");
        assert!(seconds.parse::<f64>().unwrap() > 1e9);
        assert!(text.ends_with('\n') && text.contains("atoll_wire_"));
    }
}
