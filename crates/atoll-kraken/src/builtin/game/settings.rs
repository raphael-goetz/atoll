use std::collections::BTreeMap;

use atoll_types::ContentId;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::{Dependency, Game, GameDependency, Problem, check_name, escape};

/// One declared setting. A missing default makes the override required.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Setting {
    /// A switch.
    Boolean {
        /// Value when omitted.
        default: Option<bool>,
    },
    /// A count or duration with inclusive bounds.
    Integer {
        /// Smallest valid value.
        min: i32,
        /// Largest valid value.
        max: i32,
        /// Value when omitted, inside the declared interval.
        default: Option<i32>,
    },
    /// Permanent content identity with a declared family.
    Reference {
        /// Full target schema ID, such as `atoll.kit` or `league.prize`.
        target: String,
        /// Value when omitted. Even a hidden default must resolve.
        default: Option<ContentId>,
    },
}

/// Wire representation of an override. The declaration supplies its semantics.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SettingInput {
    /// A switch.
    Boolean(bool),
    /// A count or duration.
    Integer(i32),
    /// An ID, typed against the declared target during validation.
    Reference(ContentId),
}

/// One filled-in, validated setting supplied to the guest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SettingValue {
    /// A switch.
    Boolean(bool),
    /// An integer within the declaration's bounds.
    Integer(i32),
    /// A typed reference resolved in the same release.
    Reference(GameDependency),
}

impl Setting {
    fn fallback(&self) -> Option<SettingInput> {
        match *self {
            Self::Boolean { default } => default.map(SettingInput::Boolean),
            Self::Integer { default, .. } => default.map(SettingInput::Integer),
            Self::Reference { default, .. } => default.map(SettingInput::Reference),
        }
    }

    fn resolve(
        &self,
        input: SettingInput,
        path: &str,
        edges: &mut Vec<Dependency>,
    ) -> Result<SettingValue, Problem> {
        match (self, input) {
            (Self::Boolean { .. }, SettingInput::Boolean(v)) => Ok(SettingValue::Boolean(v)),
            (Self::Integer { min, max, .. }, SettingInput::Integer(v))
                if (*min..=*max).contains(&v) =>
            {
                Ok(SettingValue::Integer(v))
            }
            (Self::Reference { target, .. }, SettingInput::Reference(id)) => {
                let dependency = GameDependency {
                    id,
                    kind: target.clone(),
                };
                edges.push(dependency.edge(path.into()));
                Ok(SettingValue::Reference(dependency))
            }
            _ => Err(Problem::new(path, "match the declared type and bounds")),
        }
    }

    fn accepts(&self, earlier: &Self) -> bool {
        if earlier.fallback().is_some() && self.fallback().is_none() {
            return false;
        }
        match (earlier, self) {
            (Self::Boolean { .. }, Self::Boolean { .. }) => true,
            (
                Self::Integer { min, max, .. },
                Self::Integer {
                    min: low,
                    max: high,
                    ..
                },
            ) => low <= min && high >= max,
            (Self::Reference { target, .. }, Self::Reference { target: next, .. }) => {
                target == next
            }
            _ => false,
        }
    }
}

impl Game {
    /// Generate a closed JSON Schema for the overrides in this particular game.
    /// Reference fields carry the target family in `x-atoll-reference`.
    pub fn settings_json_schema(&self) -> Json {
        let mut properties = BTreeMap::new();
        let mut required = Vec::new();
        for (key, declaration) in &self.settings_schema {
            let mut field = match declaration {
                Setting::Boolean { .. } => json!({"type": "boolean"}),
                Setting::Integer { min, max, .. } => {
                    json!({"type": "integer", "minimum": min, "maximum": max})
                }
                Setting::Reference { target, .. } => {
                    let mut schema: Json = schema_for!(ContentId).into();
                    schema["x-atoll-reference"] = json!(target);
                    schema
                }
            };
            if let Some(value) = declaration.fallback() {
                field["default"] = json!(value);
            } else {
                required.push(key);
            }
            properties.insert(key, field);
        }
        json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
    }

    /// Check all defaults and overrides and return fully populated guest settings.
    pub fn typed_settings(&self) -> Result<BTreeMap<String, SettingValue>, Problem> {
        self.resolve_settings(&mut Vec::new())
    }

    pub(super) fn resolve_settings(
        &self,
        edges: &mut Vec<Dependency>,
    ) -> Result<BTreeMap<String, SettingValue>, Problem> {
        for key in self.settings.keys() {
            if !self.settings_schema.contains_key(key) {
                return Err(Problem::new(
                    format!("/settings/{}", escape(key)),
                    "undeclared setting",
                ));
            }
        }
        let mut settings = BTreeMap::new();
        for (key, declaration) in &self.settings_schema {
            let path = format!("/settings_schema/{}", escape(key));
            check_name(key, &path)?;
            if let Setting::Reference { target, .. } = declaration
                && !crate::schema::valid_id(target)
            {
                return Err(Problem::new(
                    format!("{path}/target"),
                    "name the target schema",
                ));
            }
            if let Setting::Integer { min, max, .. } = declaration
                && min > max
            {
                return Err(Problem::new(
                    format!("{path}/max"),
                    "maximum must cover the minimum",
                ));
            }
            let fallback = declaration
                .fallback()
                .map(|v| declaration.resolve(v, &format!("{path}/default"), edges))
                .transpose()?;
            let path = format!("/settings/{key}");
            let value = match self.settings.get(key) {
                Some(&value) => declaration.resolve(value, &path, edges)?,
                None => {
                    fallback.ok_or_else(|| Problem::new(path, "supply this required setting"))?
                }
            };
            settings.insert(key.clone(), value);
        }
        Ok(settings)
    }

    /// Check backward compatibility within a single schema version. A breaking
    /// edit needs the normal Kraken version upgrade and explicit migration.
    pub fn compatible(&self, next: &Self) -> Result<(), Problem> {
        let breaking = |path| {
            Problem::new(
                path,
                "register a new schema version with an explicit migration",
            )
        };
        for (key, declaration) in &self.settings_schema {
            if !next
                .settings_schema
                .get(key)
                .is_some_and(|new| new.accepts(declaration))
            {
                return Err(breaking(format!("/settings_schema/{}", escape(key))));
            }
        }
        for (key, declaration) in &next.settings_schema {
            if !self.settings_schema.contains_key(key) && declaration.fallback().is_none() {
                return Err(breaking(format!("/settings_schema/{}", escape(key))));
            }
        }
        if next.players.min > self.players.min {
            return Err(breaking("/players/min".into()));
        }
        if next.players.max < self.players.max {
            return Err(breaking("/players/max".into()));
        }
        for (team, earlier) in &self.teams {
            let path = format!("/teams/{}", escape(team));
            let Some(limits) = next.teams.get(team) else {
                return Err(breaking(path));
            };
            if limits.min > earlier.min {
                return Err(breaking(format!("{path}/min")));
            }
            if limits.max < earlier.max {
                return Err(breaking(format!("{path}/max")));
            }
        }
        // Every declared team needs at least one player, so adding a team
        // would invalidate every roster constructed against the old contract.
        if let Some(team) = next.teams.keys().find(|id| !self.teams.contains_key(*id)) {
            return Err(breaking(format!("/teams/{}", escape(team))));
        }
        if next.component == self.component && self.events.iter().any(|e| !next.has_event(e)) {
            return Err(breaking("/events".into()));
        }
        Ok(())
    }
}
