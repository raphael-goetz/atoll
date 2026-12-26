//! Periodic samples are independent of assignment and admission authority.

use std::{fs, path::Path};

use atoll_control::{Assignments, Heartbeat, InstanceHealth, Intent};
use atoll_store::BlobId;
use sysinfo::{Disks, System};

use crate::{Config, Error, Processes};

pub(super) struct Inventory(System);

impl Inventory {
    pub(super) fn new() -> Result<Self, Error> {
        let mut system = System::new().map_err(|_| Error::Inventory)?;
        system.refresh_cpu_usage();
        Ok(Self(system))
    }

    pub(super) fn collect(
        &mut self,
        config: &Config,
        processes: &Processes,
        snapshot: &Assignments,
    ) -> Result<Heartbeat, Error> {
        self.0.refresh_cpu_usage();
        self.0.refresh_memory();
        let logical_cpus = self.0.cpus().len() as u32;
        let mut instances = Vec::new();
        for w in &snapshot.assignments {
            if let Some(mut s) = processes.status(w)?
                && s.exit.is_none()
            {
                // A timed-out restore can leave a late switch in the drain.
                // Report process liveness, never advertise an unauthorized
                // pin or reject the entire node's heartbeat for it.
                if w.assignment.intent != Intent::Run
                    && s.runtime
                        .as_ref()
                        .is_some_and(|r| r.release != w.manifest.content_release)
                {
                    s.runtime = None;
                }
                if let Some(report) = &mut s.runtime {
                    crate::reload::guard_withdrawal(
                        &processes.directory(w).join(crate::reload::FILE),
                        w.manifest.content_release,
                        report,
                    );
                }
                instances.push(InstanceHealth {
                    instance_id: s.instance,
                    generation: s.generation,
                    live: s.pid.is_some(),
                    ready: s.ready
                        // A child can become ready between this tick's
                        // status check and collection. Wait for pin commit.
                        && (w.manifest.map.is_none() || matches!(w.phase, atoll_control::Phase::Ready | atoll_control::Phase::Allocated))
                        && w.assignment.intent == Intent::Run
                        && s.runtime.as_ref().is_some_and(|r| r.phase.accepting()),
                    runtime: s.runtime,
                    cpu_millis: s.cpu_millis,
                    rss_bytes: s.rss_bytes,
                    attempts: w.assignment.restarts + 1,
                    limits_enforced: s.limits_enforced,
                    log_rotations: s.log_rotations,
                    log_error: s.log_error,
                });
                if instances.len() == 1024 {
                    break;
                }
            }
        }
        let available_disk_bytes = Disks::new_with_refreshed_list().ok().and_then(|disks| {
            disks
                .iter()
                .filter(|d| processes.root.starts_with(d.mount_point()))
                .max_by_key(|d| d.mount_point().components().count())
                .map(|d| d.available_space())
        });
        Ok(Heartbeat {
            world_recovery: true,
            network_id: config.network_id,
            node_id: config.node_id,
            generation: snapshot.generation,
            service_secrets: true,
            labels: config.labels.clone(),
            architecture: std::env::consts::ARCH.into(),
            physical_cpus: System::physical_core_count().ok().map(|n| n as u32),
            logical_cpus,
            total_memory_bytes: self.0.total_memory(),
            available_memory_bytes: self.0.available_memory(),
            available_disk_bytes,
            io_pressure_millis: pressure(),
            network_mbps: config.network_mbps,
            cpu_millis: (self.0.global_cpu_usage() * 10.0 * logical_cpus as f32).round() as u32,
            cached_digests: cached(&processes.cache()),
            instances,
        })
    }
}

fn pressure() -> Option<u32> {
    let data = fs::read_to_string("/proc/pressure/io").ok()?;
    let percent: f64 = data
        .lines()
        .find(|line| line.starts_with("some "))?
        .split_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))?
        .parse()
        .ok()?;
    Some((percent * 10.0).round() as u32)
}

fn cached(cache: &Path) -> Vec<String> {
    let Ok(shards) = fs::read_dir(cache.join("blobs")) else {
        return Vec::new();
    };
    let mut pins = Vec::new();
    for shard in shards.flatten() {
        let Ok(files) = fs::read_dir(shard.path()) else {
            continue;
        };
        for file in files.flatten() {
            let digest = format!(
                "{}{}",
                shard.file_name().to_string_lossy(),
                file.file_name().to_string_lossy()
            );
            if digest.parse::<BlobId>().is_ok() {
                pins.push(digest);
                if pins.len() == 256 {
                    return pins;
                }
            }
        }
    }
    pins
}
