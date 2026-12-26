//! The exec helper confines the server thread before it runs any application
//! code. The monitor and agent retain access to their own files.

use std::{env, io, path::Path};

use landlock::{
    ABI, Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus,
};

use super::Launch;
use crate::access::{open_pinned, regular_file};

// Standard dynamic loader locations. The loader itself needs execute rights.
const LIBRARIES: &[&str] = &["/lib", "/lib64", "/usr/lib", "/usr/lib64"];
// sysinfo samples this PID directly. Do not grant the process table, another
// process's descriptors, or even the complete subtree of /proc/self.
const RUNTIME: &[&str] = &[
    "/etc/ld.so.cache",
    "/etc/localtime",
    "/dev/urandom",
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/proc/stat",
    "/proc/uptime",
    "/proc/self/cgroup",
    "/proc/self/maps",
    "/proc/self/stat",
    "/proc/self/statm",
    "/proc/self/status",
    "/sys/devices/system/cpu/online",
];

pub(super) fn confine(directory: &Path, launch: &Launch) -> io::Result<()> {
    let node = directory
        .ancestors()
        .nth(4)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let instance = node.join("dev/instances").join(launch.instance.to_string());
    if directory != instance.join(launch.generation.to_string()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }

    // Handle every filesystem access through ABI 3 (including truncate and
    // cross-directory rename). Never grant execution, symlink creation or
    // special-file creation under server-writable roots.
    let mut rules = Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V3))
        .and_then(Ruleset::create)
        .map_err(io::Error::other)?;
    let writable = AccessFs::ReadDir
        | AccessFs::ReadFile
        | AccessFs::WriteFile
        | AccessFs::Truncate
        | AccessFs::MakeDir
        | AccessFs::MakeReg
        | AccessFs::RemoveDir
        | AccessFs::RemoveFile
        | AccessFs::Refer;
    for root in [directory, &instance.join("data")] {
        // Use the descriptor opened without following links as the rule's
        // anchor. Canonicalizing a symlink would grant the target itself.
        let handle = open_pinned(root)?;
        if !handle.metadata()?.is_dir() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        rules = rules
            .add_rule(PathBeneath::new(handle, writable))
            .map_err(io::Error::other)?;
    }
    let execute = AccessFs::ReadFile | AccessFs::Execute;
    rules = rules
        .add_rule(PathBeneath::new(open_pinned(&launch.executable)?, execute))
        .map_err(io::Error::other)?;
    if launch.executable == env::current_exe()? {
        // Only the bundled runtime gets the node's forwarding key. Never
        // grant a path taken from the rendered server configuration.
        let secret = regular_file(&node.join("forwarding.secret"))?;
        rules = rules
            .add_rule(PathBeneath::new(secret, AccessFs::ReadFile))
            .map_err(io::Error::other)?;
    }
    for (paths, access) in [
        (LIBRARIES, execute),
        (RUNTIME, AccessFs::ReadFile.into()),
        (&["/dev/null"][..], AccessFs::ReadFile | AccessFs::WriteFile),
    ] {
        for path in paths {
            if Path::new(path).try_exists()? {
                let handle = PathFd::new(path).map_err(io::Error::other)?;
                rules = rules
                    .add_rule(PathBeneath::new(handle, access))
                    .map_err(io::Error::other)?;
            }
        }
    }
    let status = rules.restrict_self().map_err(io::Error::other)?;
    if status.ruleset != RulesetStatus::FullyEnforced {
        tracing::warn!(
            enforcement = ?status.ruleset,
            "Landlock protection is limited on this host. Use separate OS accounts for each environment."
        );
    }
    Ok(())
}
