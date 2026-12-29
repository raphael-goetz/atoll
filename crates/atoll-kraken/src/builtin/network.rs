//! Scheduled network policy. Evaluation reads only a pinned definition,
//! the supplied instant and authenticated player information.

use std::collections::{BTreeMap, BTreeSet};

use atoll_types::{ContentId, GroupId, PlayerId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    BindingCatalog, MESSAGE, Problem,
    validation::{escape, name},
};
use crate::Dependency;

/// Logical destinations, maintenance, events and feature rollouts.
pub const NETWORK_SETTINGS: &str = "atoll.network_settings";

impl BindingCatalog {
    /// Restrict routes to registered groups of this network. Without any
    /// registration a route may name every group ID, and the router refuses a
    /// group that does not exist. Register the trusted directory before
    /// installing the schema or staging a consumer snapshot.
    pub fn register_group(&mut self, group: GroupId) -> Result<(), Problem> {
        let groups = self.groups.get_or_insert_default();
        if groups.len() >= 4096 || !groups.insert(group) {
            return Err(Problem::new(
                "/groups",
                "register at most 4096 distinct destination groups",
            ));
        }
        Ok(())
    }
}

/// A network-local policy snapshot. All time intervals include the start
/// instant and exclude the end instant.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkSettings {
    /// Stable logical route name to registered destination.
    #[schemars(extend("maxProperties" = 256))]
    pub routes: BTreeMap<String, GroupId>,
    // Kept for older content. Nothing enforces it, `network.access.set` closes a
    // network. The line below is part of the installed type and must not change.
    /// Optional access restriction and localized announcement.
    pub maintenance: Option<Maintenance>,
    /// Time-limited activities by stable logical name.
    #[serde(default)]
    #[schemars(extend("maxProperties" = 256))]
    pub events: BTreeMap<String, ScheduledEvent>,
    /// Independently scheduled switches by stable logical name.
    #[serde(default)]
    #[schemars(extend("maxProperties" = 256))]
    pub flags: BTreeMap<String, FeatureFlag>,
}

/// Presentation for a planned outage. Role membership comes from the host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Maintenance {
    /// Localized `atoll.message` in the same release.
    pub message: ContentId,
    /// Roles that may pass this restriction during the outage.
    #[serde(default)]
    #[schemars(extend("maxItems" = 64, "uniqueItems" = true))]
    pub allowed_roles: Vec<String>,
    /// First instant of maintenance.
    pub starts_at: Timestamp,
    /// First instant of ordinary operation.
    pub ends_at: Timestamp,
}

/// An activity made available on one local route for a fixed time.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduledEvent {
    /// Key in [NetworkSettings::routes].
    pub route: String,
    /// First instant the activity is available.
    pub starts_at: Timestamp,
    /// First instant the activity is closed.
    pub ends_at: Timestamp,
}

/// A named flag remains disabled outside its activation window.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeatureFlag {
    /// First instant this rule can enable the flag.
    pub starts_at: Timestamp,
    /// Optional automatic deactivation.
    pub ends_at: Option<Timestamp>,
    /// Audience or constant value.
    pub rule: FlagRule,
}

/// Only these tests can turn a flag on. No expressions are evaluated.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FlagRule {
    /// Constant value during the window.
    Boolean {
        /// Value for every player.
        enabled: bool,
    },
    /// Nested cohorts. Increasing the percentage never ejects a player.
    Percentage {
        /// Whole percentage of the stable hash buckets to enable.
        #[schemars(range(max = 100))]
        percent: u8,
    },
    /// Enable for players with any listed role.
    Roles {
        /// Distinct role names.
        #[schemars(extend("minItems" = 1, "maxItems" = 64, "uniqueItems" = true))]
        roles: Vec<String>,
    },
}

fn check_names<T>(entries: &BTreeMap<String, T>, path: &str) -> Result<(), Problem> {
    if entries.len() > 256 {
        return Err(Problem::new(path, "define at most 256 entries"));
    }
    for key in entries.keys() {
        if !name(key) {
            return Err(Problem::new(
                format!("{path}/{}", escape(key)),
                "use a short lowercase logical name",
            ));
        }
    }
    Ok(())
}

fn check_roles(roles: &[String], path: &str) -> Result<(), Problem> {
    if roles.len() > 64 {
        return Err(Problem::new(path, "use at most 64 roles"));
    }
    let mut seen = BTreeSet::new();
    for (i, role) in roles.iter().enumerate() {
        if !name(role) || !seen.insert(role) {
            return Err(Problem::new(
                format!("{path}/{i}"),
                "use a distinct lowercase role name",
            ));
        }
    }
    Ok(())
}

fn check_window(start: Timestamp, end: Timestamp, path: &str) -> Result<(), Problem> {
    if end <= start {
        return Err(Problem::new(
            format!("{path}/ends_at"),
            "end the activation window after it starts",
        ));
    }
    Ok(())
}

impl NetworkSettings {
    /// Check every destination and schedule against the trusted group catalog,
    /// if there is one.
    /// The release graph resolves the returned localized message reference.
    pub fn validate(&self, groups: Option<&BTreeSet<GroupId>>) -> Result<Vec<Dependency>, Problem> {
        check_names(&self.routes, "/routes")?;
        check_names(&self.events, "/events")?;
        check_names(&self.flags, "/flags")?;
        for (route, group) in &self.routes {
            if groups.is_some_and(|known| !known.contains(group)) {
                return Err(Problem::new(
                    format!("/routes/{route}"),
                    "select a registered group in this network",
                ));
            }
        }
        let mut edges = Vec::new();
        if let Some(window) = &self.maintenance {
            check_window(window.starts_at, window.ends_at, "/maintenance")?;
            check_roles(&window.allowed_roles, "/maintenance/allowed_roles")?;
            edges.push(Dependency {
                path: "/maintenance/message".into(),
                id: window.message,
                schema: MESSAGE.into(),
            });
        }
        for (key, event) in &self.events {
            let path = format!("/events/{key}");
            check_window(event.starts_at, event.ends_at, &path)?;
            if !self.has_route(&event.route) {
                return Err(Problem::new(
                    format!("{path}/route"),
                    "select a logical route from this revision",
                ));
            }
        }
        for (key, flag) in &self.flags {
            let path = format!("/flags/{key}");
            if let Some(end) = flag.ends_at {
                check_window(flag.starts_at, end, &path)?;
            }
            match &flag.rule {
                FlagRule::Percentage { percent } if *percent > 100 => {
                    return Err(Problem::new(
                        format!("{path}/rule/percent"),
                        "use a percentage from 0 to 100",
                    ));
                }
                FlagRule::Roles { roles } => {
                    let path = format!("{path}/rule/roles");
                    if roles.is_empty() {
                        return Err(Problem::new(path, "allow at least one role"));
                    }
                    check_roles(roles, &path)?;
                }
                _ => {}
            }
        }
        Ok(edges)
    }

    /// Does this revision declare the logical destination?
    pub fn has_route(&self, name: &str) -> bool {
        self.routes.contains_key(name)
    }

    /// Localized explanation to show when maintenance blocks this viewer.
    /// Passing this check does not reserve a seat or bypass other admission rules.
    pub fn maintenance_message(
        &self,
        now: Timestamp,
        roles: &BTreeSet<String>,
    ) -> Option<ContentId> {
        let window = self.maintenance.as_ref()?;
        (window.starts_at <= now
            && now < window.ends_at
            && !window.allowed_roles.iter().any(|role| roles.contains(role)))
        .then_some(window.message)
    }

    /// Resolve an activity only while it is open.
    pub fn event_destination(&self, event: &str, now: Timestamp) -> Option<GroupId> {
        let event = self.events.get(event)?;
        if event.starts_at <= now && now < event.ends_at {
            self.routes.get(&event.route).copied()
        } else {
            None
        }
    }

    /// Evaluate a flag without reading the clock or any live system.
    /// Unknown, expired and not-yet-active flags are off.
    pub fn flag_enabled(
        &self,
        flag: &str,
        now: Timestamp,
        player: PlayerId,
        roles: &BTreeSet<String>,
    ) -> bool {
        let Some(rule) = self.flags.get(flag) else {
            return false;
        };
        if now < rule.starts_at || rule.ends_at.is_some_and(|end| now >= end) {
            return false;
        }
        match &rule.rule {
            FlagRule::Boolean { enabled } => *enabled,
            FlagRule::Percentage { percent } => bucket(flag, player) < u32::from(*percent),
            FlagRule::Roles { roles: allowed } => allowed.iter().any(|role| roles.contains(role)),
        }
    }
}

// This byte contract is shared across processes and architectures. Do not
// include the release, time or percentage, which would reshuffle cohorts.
fn bucket(flag: &str, player: PlayerId) -> u32 {
    let digest = blake3::Hasher::new()
        .update(b"atoll.flag.v1\0")
        .update(flag.as_bytes())
        .update(&[0])
        .update(player.0.as_bytes())
        .finalize();
    let [a, b, c, d, ..] = *digest.as_bytes();
    u32::from_be_bytes([a, b, c, d]) % 100
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn example() -> Value {
        let doc = include_str!("../../../../docs/development/kraken-network.md");
        let body = doc
            .split_once("```json")
            .unwrap()
            .1
            .split("```")
            .next()
            .unwrap();
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn schema_checks_the_documented_policy_and_pinpoints_bad_schedules() {
        let mut catalog = BindingCatalog::default();
        catalog
            .register_group("grp_01J00000000000000000000001".parse().unwrap())
            .unwrap();
        let schema = catalog
            .schemas()
            .into_iter()
            .find(|schema| schema.id == NETWORK_SETTINGS)
            .unwrap();
        let id = ContentId::generate();
        let policy = example();
        let edges = schema.validate(id, &policy).unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].path, "/maintenance/message");
        assert_eq!(edges[0].schema, MESSAGE);
        for (path, value) in [
            ("/routes/duel", json!("grp_01J00000000000000000000002")),
            (
                "/maintenance/ends_at",
                policy["maintenance"]["starts_at"].clone(),
            ),
            ("/maintenance/allowed_roles/0", json!("*")),
            ("/events/weekend_cup/route", json!("closed")),
            ("/events/weekend_cup/starts_at", json!("tomorrow")),
            ("/flags/new_arena/rule/percent", json!(101)),
            ("/flags/cup_preview/rule/roles/1", json!("builder")),
            ("/flags/new_arena/ends_at", json!("2027-01-02T09:00:00Z")),
        ] {
            let mut bad = policy.clone();
            *bad.pointer_mut(path).unwrap() = value;
            let error = schema.validate(id, &bad).unwrap_err();
            assert_eq!(error.details["path"], path, "{error:?}");
        }
    }

    #[test]
    fn independent_snapshots_follow_the_same_windows_without_a_clock_service() {
        let first: NetworkSettings = serde_json::from_value(example()).unwrap();
        let second: NetworkSettings = serde_json::from_value(example()).unwrap();
        let player = "00000000-0000-0000-0000-000000000001".parse().unwrap();
        let visitor = BTreeSet::new();
        let staff = BTreeSet::from(["operator".to_owned()]);
        let outage = "2027-01-02T09:00:00Z".parse().unwrap();
        let open = "2027-01-02T10:00:00Z".parse().unwrap();
        let close = "2027-01-02T18:00:00Z".parse().unwrap();
        for policy in [&first, &second] {
            assert!(policy.maintenance_message(outage, &visitor).is_some());
            assert!(policy.maintenance_message(outage, &staff).is_none());
            assert!(policy.maintenance_message(open, &visitor).is_none());
            assert_eq!(policy.event_destination("weekend_cup", outage), None);
            assert_eq!(
                policy.event_destination("weekend_cup", open),
                Some(policy.routes["duel"])
            );
            assert_eq!(policy.event_destination("weekend_cup", close), None);
            assert!(!policy.flag_enabled("spectating", outage, player, &visitor));
            assert!(policy.flag_enabled("spectating", open, player, &visitor));
            assert!(!policy.flag_enabled("cup_preview", outage, player, &visitor));
            assert!(policy.flag_enabled("cup_preview", outage, player, &staff));
            assert!(!policy.flag_enabled("new_arena", close, player, &visitor));
            assert!(!policy.flag_enabled("unknown", open, player, &staff));
        }
    }

    #[test]
    fn rollout_is_stable_across_processes() {
        let mut policy: NetworkSettings = serde_json::from_value(example()).unwrap();
        let open = "2027-01-02T10:00:00Z".parse().unwrap();
        let mut buckets = Vec::new();
        for n in 0..32 {
            let player = format!("00000000-0000-0000-0000-{n:012}").parse().unwrap();
            let bucket = bucket("new_arena", player);
            buckets.push(bucket);
            for percent in [0, 25, 50, 100] {
                policy.flags.get_mut("new_arena").unwrap().rule = FlagRule::Percentage { percent };
                assert_eq!(
                    policy.flag_enabled("new_arena", open, player, &BTreeSet::new()),
                    bucket < u32::from(percent)
                );
            }
        }
        assert!(buckets.iter().any(|b| *b < 25));
        assert!(buckets.iter().any(|b| *b >= 25));
        let actual = format!("{buckets:?}");
        const EXPECTED: &str = "ATOLL_TEST_EXPECTED_FLAG_BUCKETS";
        if let Ok(expected) = std::env::var(EXPECTED) {
            assert_eq!(actual, expected);
        } else {
            // The child starts with fresh hash seeds and a separate address space.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("rollout_is_stable_across_processes")
                .env(EXPECTED, actual)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
    }
}
