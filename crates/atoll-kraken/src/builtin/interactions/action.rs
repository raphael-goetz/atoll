use std::collections::{BTreeMap, BTreeSet};

use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::MENU;
use crate::{
    Dependency,
    builtin::{
        GAME, Game, KIT, NETWORK_SETTINGS, NetworkSettings, Problem, REWARD, Value, Values,
        validation::{Targets, decode, escape, name},
    },
};

/// One interaction. A binding cannot contain a sequence, script, command or callback.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Open the first page of another menu.
    OpenMenu {
        /// Permanent menu identity.
        menu: ContentId,
    },
    /// Invoke an explicitly approved operation with exactly its declared
    /// inputs. The approval holds for every player who can open the menu.
    RunOperation {
        /// Exact registry name.
        operation: String,
        /// Only literal values in the registered domains.
        #[schemars(extend("maxProperties" = 16))]
        parameters: Values,
    },
    /// Emit one event declared by a game in this release.
    EmitEvent {
        /// Owning game.
        game: ContentId,
        /// Name in the game's event list.
        event: String,
    },
    /// Address an entry of this release with a named player interaction.
    Interact {
        /// Definition family of the addressed entry.
        family: String,
        /// Permanent entry ID, resolved to a revision at publication.
        entry: ContentId,
        /// Local action name delivered to listening recipes.
        action: String,
        /// Optional place for a figure. The entry must reference it and
        /// its map must be the one assigned to the server.
        place: Option<ContentId>,
    },
    /// Equip a versioned kit. Its waiting time ends with the server process
    /// and does not follow a player to another server.
    GiveKit {
        /// Permanent kit identity.
        kit: ContentId,
    },
    /// Claim a released currency reward once per player on the network.
    GiveReward {
        /// Permanent reward identity.
        reward: ContentId,
    },
    /// Ask the router to admit the viewer to a logical destination. Works with
    /// `atoll up`. Building, development and queued groups and groups of
    /// another environment are refused.
    Transfer {
        /// Network settings defining the route.
        network: ContentId,
        /// Route name within these settings.
        route: String,
    },
}

/// Parameter domains for operations exposed to authored interactions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Parameter {
    /// A JSON boolean.
    Boolean,
    /// An integer within both inclusive bounds.
    Integer {
        /// Smallest allowed value.
        min: i32,
        /// Largest allowed value.
        max: i32,
    },
    /// One of a finite set of literal identifiers.
    Choice {
        /// One to 64 distinct options.
        options: BTreeSet<String>,
    },
}

impl Parameter {
    fn valid(&self) -> bool {
        match self {
            Self::Boolean => true,
            Self::Integer { min, max } => min <= max,
            Self::Choice { options } => {
                (1..=64).contains(&options.len()) && options.iter().all(|s| name(s))
            }
        }
    }

    fn accepts(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Boolean, Value::Bool(_)) => true,
            (Self::Integer { min, max }, Value::Int(n)) => {
                (i64::from(*min)..=i64::from(*max)).contains(n)
            }
            (Self::Choice { options }, Value::Text(s)) => name(s) && options.contains(s),
            _ => false,
        }
    }
}

/// Actions whose destinations come from the frozen content graph.
/// Operations always require individual registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationKind {
    /// A menu.
    OpenMenu,
    /// A named game event.
    EmitEvent,
    /// A named interaction on a released definition.
    Interact,
    /// A kit.
    GiveKit,
    /// A reward.
    GiveReward,
    /// A logical route in a network settings entry.
    Transfer,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    permission: String,
    // Either an exact ID or ID/name. Names cannot contain a slash.
    only: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    permission: String,
    parameters: BTreeMap<String, Parameter>,
}

/// Immutable at schema registration. Each permission is checked against the
/// caller's effective capabilities. No permission is read from the payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionCatalog {
    destinations: BTreeMap<DestinationKind, Policy>,
    operations: BTreeMap<String, Operation>,
    /// Capability to name an operation without a registration here. Naming
    /// one grants nothing: the control plane runs only operations that its
    /// own approval list holds at the moment of the click.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unlisted: Option<String>,
}

/// A reward can create money. Binding one needs the settlement grant as well
/// as the right to edit the menu.
impl Default for ActionCatalog {
    fn default() -> Self {
        use DestinationKind::*;
        Self {
            destinations: [
                (OpenMenu, "cms.write"),
                (EmitEvent, "cms.write"),
                (Interact, "cms.write"),
                (GiveKit, "cms.write"),
                (GiveReward, "rewards.settle"),
                (Transfer, "cms.write"),
            ]
            .map(|(kind, permission)| {
                (
                    kind,
                    Policy {
                        permission: permission.into(),
                        only: BTreeMap::new(),
                    },
                )
            })
            .into(),
            operations: BTreeMap::new(),
            unlisted: Some("cms.write".into()),
        }
    }
}

fn dotted(s: &str) -> bool {
    s.len() <= 128
        && s.contains('.')
        && s.split('.').all(|segment| {
            segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn check_permission(permission: &str) -> Result<(), Problem> {
    if !dotted(permission) || matches!(permission, "auth.login" | "auth.logout") {
        return Err(Problem::new("/permission", "supply an exact capability"));
    }
    Ok(())
}

impl ActionCatalog {
    fn policy(&mut self, kind: DestinationKind) -> Result<&mut Policy, Problem> {
        self.destinations
            .get_mut(&kind)
            .ok_or_else(|| Problem::new("/destinations", "install this action kind"))
    }

    /// Set the capability for a kind with no per-destination restrictions.
    /// Once the first destination is registered only explicit entries can match.
    pub fn set_permission(
        &mut self,
        kind: DestinationKind,
        permission: &str,
    ) -> Result<(), Problem> {
        check_permission(permission)?;
        self.policy(kind)?.permission = permission.into();
        Ok(())
    }

    fn restrict(
        &mut self,
        kind: DestinationKind,
        id: ContentId,
        member: Option<&str>,
        permission: &str,
    ) -> Result<(), Problem> {
        check_permission(permission)?;
        if member.is_some_and(|s| !name(s)) {
            return Err(Problem::new("/name", "use a bounded route or event name"));
        }
        let key = member.map_or_else(|| id.to_string(), |s| format!("{id}/{s}"));
        let rules = &mut self.policy(kind)?.only;
        if rules.len() >= 256 || rules.contains_key(&key) {
            return Err(Problem::new(
                "/destinations",
                "register at most 256 distinct targets per kind",
            ));
        }
        rules.insert(key, permission.into());
        Ok(())
    }

    /// Restrict menu navigation to explicitly registered destinations.
    pub fn register_menu(&mut self, id: ContentId, permission: &str) -> Result<(), Problem> {
        self.restrict(DestinationKind::OpenMenu, id, None, permission)
    }

    /// Restrict kit grants to explicitly registered kits.
    pub fn register_kit(&mut self, id: ContentId, permission: &str) -> Result<(), Problem> {
        self.restrict(DestinationKind::GiveKit, id, None, permission)
    }

    /// Restrict reward grants to explicitly registered rewards.
    pub fn register_reward(&mut self, id: ContentId, permission: &str) -> Result<(), Problem> {
        self.restrict(DestinationKind::GiveReward, id, None, permission)
    }

    /// Restrict transfers to explicitly registered settings and route pairs.
    pub fn register_route(
        &mut self,
        network: ContentId,
        route: &str,
        permission: &str,
    ) -> Result<(), Problem> {
        self.restrict(DestinationKind::Transfer, network, Some(route), permission)
    }

    /// Restrict event emission to explicitly registered game and event pairs.
    pub fn register_event(
        &mut self,
        game: ContentId,
        event: &str,
        permission: &str,
    ) -> Result<(), Problem> {
        self.restrict(DestinationKind::EmitEvent, game, Some(event), permission)
    }

    /// Restrict interactions to explicitly registered entry and action pairs.
    pub fn register_interaction(
        &mut self,
        entry: ContentId,
        action: &str,
        permission: &str,
    ) -> Result<(), Problem> {
        self.restrict(DestinationKind::Interact, entry, Some(action), permission)
    }

    /// Expose a trusted operation with its exact capability and an explicit
    /// bounded subset of the input contract approved for player interactions.
    /// From the first registration on, only registered operations can be named.
    pub fn register_operation(
        &mut self,
        operation: &str,
        permission: &str,
        parameters: BTreeMap<String, Parameter>,
    ) -> Result<(), Problem> {
        check_permission(permission)?;
        if !dotted(operation)
            || self.operations.len() >= 256
            || self.operations.contains_key(operation)
        {
            return Err(Problem::new(
                "/operation",
                "register at most 256 distinct operation names",
            ));
        }
        if parameters.len() > 16
            || parameters
                .iter()
                .any(|(key, rule)| !name(key) || !rule.valid())
        {
            return Err(Problem::new(
                "/parameters",
                "declare at most 16 named, bounded parameters",
            ));
        }
        self.unlisted = None;
        self.operations.insert(
            operation.into(),
            Operation {
                permission: permission.into(),
                parameters,
            },
        );
        Ok(())
    }

    /// Recheck a single click with current authority before dispatch. The
    /// runtime must also check session ownership and the active revision.
    pub fn authorize(&self, action: &Action, allows: &dyn Fn(&str) -> bool) -> Result<(), Problem> {
        self.check(action, "", allows).map(|_| ())
    }

    pub(in crate::builtin) fn check(
        &self,
        action: &Action,
        path: &str,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<Option<Dependency>, Problem> {
        use DestinationKind::*;
        let (kind, id, schema, field, member) = match action {
            Action::OpenMenu { menu } => (OpenMenu, menu, MENU, "menu", None),
            Action::GiveKit { kit } => (GiveKit, kit, KIT, "kit", None),
            Action::GiveReward { reward } => (GiveReward, reward, REWARD, "reward", None),
            Action::Transfer { network, route } => (
                Transfer,
                network,
                NETWORK_SETTINGS,
                "network",
                Some(("route", route)),
            ),
            Action::EmitEvent { game, event } => {
                (EmitEvent, game, GAME, "game", Some(("event", event)))
            }
            Action::Interact {
                family,
                entry,
                action,
                ..
            } => {
                if !dotted(family) {
                    return Err(Problem::new(
                        format!("{path}/family"),
                        "name the entry type",
                    ));
                }
                (
                    Interact,
                    entry,
                    family.as_str(),
                    "entry",
                    Some(("action", action)),
                )
            }
            Action::RunOperation {
                operation,
                parameters,
            } => {
                if let Some(permission) = &self.unlisted
                    && dotted(operation)
                {
                    require(permission, allows, &format!("{path}/operation"))?;
                    check_literals(parameters, &format!("{path}/parameters"))?;
                    return Ok(None);
                }
                let rule = self
                    .operations
                    .get(operation)
                    .filter(|_| dotted(operation))
                    .ok_or_else(|| {
                        Problem::new(format!("{path}/operation"), "select an approved operation")
                    })?;
                require(&rule.permission, allows, &format!("{path}/operation"))?;
                rule.check(parameters, &format!("{path}/parameters"))?;
                return Ok(None);
            }
        };
        let mut key = id.to_string();
        let pointer = format!("{path}/{field}");
        let mut binding = pointer.clone();
        if let Some((field, value)) = member {
            binding = format!("{path}/{field}");
            if !name(value) {
                return Err(Problem::new(binding, "use a declared route or event name"));
            }
            key.push('/');
            key.push_str(value);
        }
        let permission = self
            .destinations
            .get(&kind)
            .and_then(|policy| {
                if policy.only.is_empty() {
                    Some(&policy.permission)
                } else {
                    policy.only.get(&key)
                }
            })
            .ok_or_else(|| Problem::new(&binding, "select a registered destination"))?;
        require(permission, allows, &binding)?;
        Ok(Some(Dependency {
            id: *id,
            schema: schema.into(),
            path: pointer,
        }))
    }
}

fn require(permission: &str, allows: &dyn Fn(&str) -> bool, path: &str) -> Result<(), Problem> {
    if check_permission(permission).is_err() || !allows(permission) {
        return Err(Problem::new(path, "binding exceeds the actor's authority"));
    }
    Ok(())
}

/// The bounds every parameter domain shares, for an operation whose domains
/// only the control plane knows.
fn check_literals(values: &Values, path: &str) -> Result<(), Problem> {
    if values.len() > 16 {
        return Err(Problem::new(path, "limit the operation to 16 parameters"));
    }
    for (key, value) in values {
        if !name(key) || matches!(value, Value::Text(text) if !name(text)) {
            return Err(Problem::new(
                format!("{path}/{}", escape(key)),
                "use a short name with a number, a boolean or a literal identifier",
            ));
        }
    }
    Ok(())
}

/// Check a click's literal values against the domains an operator approved:
/// every parameter is present, in its domain, and no other one is.
pub fn check_parameters(
    parameters: &BTreeMap<String, Parameter>,
    values: &Values,
) -> Result<(), Problem> {
    Operation {
        permission: String::new(),
        parameters: parameters.clone(),
    }
    .check(values, "/parameters")
}

impl Operation {
    fn check(&self, values: &Values, path: &str) -> Result<(), Problem> {
        if self.parameters.len() > 16 {
            return Err(Problem::new(path, "limit the operation to 16 parameters"));
        }
        for (key, value) in values {
            if !name(key)
                || !self
                    .parameters
                    .get(key)
                    .is_some_and(|rule| rule.valid() && rule.accepts(value))
            {
                return Err(Problem::new(
                    format!("{path}/{}", escape(key)),
                    "use a registered parameter with an allowed literal value",
                ));
            }
        }
        if let Some(key) = self.parameters.keys().find(|k| !values.contains_key(*k)) {
            return Err(Problem::new(
                format!("{path}/{}", escape(key)),
                "supply this required parameter",
            ));
        }
        Ok(())
    }
}

impl Action {
    pub(in crate::builtin) fn check_resolved(
        &self,
        targets: &Targets,
        path: &str,
    ) -> Result<(), Problem> {
        match self {
            Self::Transfer { network, route }
                if !targets
                    .get(network)
                    .and_then(|entry| decode::<NetworkSettings>(&entry.payload).ok())
                    .is_some_and(|settings| settings.has_route(route)) =>
            {
                Err(Problem::new(
                    format!("{path}/route"),
                    "select a route in the pinned network settings",
                ))
            }
            Self::EmitEvent { game, event }
                if !targets
                    .get(game)
                    .and_then(|entry| decode::<Game>(&entry.payload).ok())
                    .is_some_and(|definition| definition.has_event(event)) =>
            {
                Err(Problem::new(
                    format!("{path}/event"),
                    "select an event declared by the pinned game",
                ))
            }
            _ => Ok(()),
        }
    }
}

/// Every action of one kind in this payload, by its field.
#[cfg(not(target_arch = "wasm32"))]
fn actions<'a>(
    payload: &'a serde_json::Value,
    kind: &str,
) -> Vec<(String, &'a serde_json::Map<String, serde_json::Value>)> {
    fn walk<'a>(
        value: &'a serde_json::Value,
        kind: &str,
        path: &str,
        found: &mut Vec<(String, &'a serde_json::Map<String, serde_json::Value>)>,
    ) {
        match value {
            serde_json::Value::Object(fields) => {
                if fields.get("kind").and_then(serde_json::Value::as_str) == Some(kind) {
                    found.push((path.to_owned(), fields));
                    return;
                }
                for (name, value) in fields {
                    walk(value, kind, &format!("{path}/{}", escape(name)), found);
                }
            }
            serde_json::Value::Array(items) => {
                for (i, value) in items.iter().enumerate() {
                    walk(value, kind, &format!("{path}/{i}"), found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(payload, kind, "", &mut found);
    found
}

/// Every operation that an action in this payload names, by its field.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn named_operations(payload: &serde_json::Value) -> Vec<(String, &str)> {
    actions(payload, "run_operation")
        .into_iter()
        .filter_map(|(path, fields)| {
            Some((
                format!("{path}/operation"),
                fields.get("operation")?.as_str()?,
            ))
        })
        .collect()
}

/// Every word that a click on this payload sends to a part, after the type
/// of the entry that it belongs to.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sent_words(payload: &serde_json::Value) -> Vec<(&str, &str)> {
    actions(payload, "interact")
        .into_iter()
        .filter_map(|(_, fields)| {
            Some((
                fields.get("family")?.as_str()?,
                fields.get("action")?.as_str()?,
            ))
        })
        .collect()
}
