use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{RouteRequest, Rule, RuleSet, Selection};

/// A validation diagnostic that never echoes user input.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FieldError {
    /// Path within the submitted policy or request.
    pub path: String,
    /// Corrective guidance.
    pub message: String,
}

/// Field diagnostics from validating an entire submission.
#[derive(
    Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema, thiserror::Error,
)]
#[error("invalid routing input")]
pub struct ValidationErrors {
    /// Diagnostics in declaration order.
    pub errors: Vec<FieldError>,
}

impl ValidationErrors {
    fn push(&mut self, path: impl Into<String>, message: &str) {
        self.errors.push(FieldError {
            path: path.into(),
            message: message.into(),
        });
    }

    fn finish(self) -> Result<(), Self> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self)
        }
    }

    fn tags(&mut self, prefix: &str, values: &[(&str, &Option<String>)]) {
        for (field, value) in values {
            if value.as_ref().is_some_and(|v| !tag(v)) {
                self.push(
                    format!("{prefix}{field}"),
                    "Use a nonempty identifier of at most 128 bytes",
                );
            }
        }
    }

    fn list(&mut self, path: &str, values: &[String], limit: usize) {
        if values.len() > limit {
            self.push(path, &format!("Provide at most {limit} identifiers"));
            return;
        }
        let mut seen = BTreeSet::new();
        for (index, value) in values.iter().enumerate() {
            if !tag(value) || !seen.insert(value) {
                self.push(
                    format!("{path}[{index}]"),
                    "Use distinct, valid identifiers",
                );
            }
        }
    }
}

fn tag(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-/".contains(&b))
}

fn hostname(text: &str) -> bool {
    let host = text.strip_suffix('.').unwrap_or(text);
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

impl RouteRequest {
    /// Validate bounded simulation inputs before scanning the directory.
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::default();
        if self.host.encode_utf16().nth(255).is_some() || self.host.chars().any(char::is_control) {
            errors.push(
                "host",
                "Use a bounded Java virtual host without control characters",
            );
        }
        if self.party_size == 0 {
            errors.push("party_size", "Request at least one seat");
        }
        if self.protocol <= 0 {
            errors.push("protocol", "Use a positive protocol number");
        }
        errors.tags(
            "",
            &[
                ("group", &self.group),
                ("instance", &self.instance),
                ("release", &self.release),
                ("phase", &self.phase),
                ("player_state", &self.player_state),
                ("party_state", &self.party_state),
            ],
        );
        errors.list("permissions", &self.permissions, 128);
        errors.list("excluded", &self.excluded, 4096);
        errors.finish()
    }
}

#[derive(Debug)]
enum Host {
    Any,
    Exact(String),
    Suffix(String),
}

impl Host {
    fn compile(pattern: Option<&str>, path: &str, errors: &mut ValidationErrors) -> Self {
        let Some(pattern) = pattern else {
            return Self::Any;
        };
        let suffix = pattern.strip_prefix("*.");
        if !hostname(suffix.unwrap_or(pattern)) {
            errors.push(
                path,
                "Use a DNS name or a leading *. followed by a DNS name",
            );
        }
        let host = pattern.trim_end_matches('.').to_ascii_lowercase();
        if suffix.is_some() {
            Self::Suffix(host[1..].into())
        } else {
            Self::Exact(host)
        }
    }

    fn matches(&self, host: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Exact(exact) => exact == host,
            Self::Suffix(suffix) => {
                host.len() > suffix.len() && host.ends_with(suffix) && hostname(host)
            }
        }
    }
}

#[derive(Debug)]
struct Clause {
    host: Host,
    rule: Rule,
}

impl Clause {
    fn matches(&self, host: &str, r: &RouteRequest) -> bool {
        let c = &self.rule.when;
        self.host.matches(host)
            && c.purpose.is_none_or(|v| v == r.purpose)
            && c.protocol.is_none_or(|v| v == r.protocol)
            && c.min_party_size.is_none_or(|v| v <= r.party_size)
            && c.max_party_size.is_none_or(|v| r.party_size <= v)
            && (c.group.is_none() || c.group == r.group)
            && (c.instance.is_none() || c.instance == r.instance)
            && (c.player_state.is_none() || c.player_state == r.player_state)
            && (c.party_state.is_none() || c.party_state == r.party_state)
            && (c.phase.is_none() || c.phase == r.phase)
            && (c.release.is_none() || c.release == r.release)
            && c.permissions.iter().all(|p| r.permissions.contains(p))
    }
}

/// Immutable, ordered routing policy. Construct once per publication and
/// share via the directory snapshot.
#[derive(Debug)]
pub struct CompiledPolicy {
    revision: u64,
    clauses: Vec<Clause>,
}

impl Default for CompiledPolicy {
    fn default() -> Self {
        Self {
            revision: 0,
            clauses: RuleSet::default()
                .rules
                .into_iter()
                .map(|rule| Clause {
                    host: Host::Any,
                    rule,
                })
                .collect(),
        }
    }
}

impl CompiledPolicy {
    /// Validate and compile without changing any active revision.
    pub fn compile(revision: u64, source: &RuleSet) -> Result<Self, ValidationErrors> {
        let mut errors = ValidationErrors::default();
        if !(1..=512).contains(&source.rules.len()) {
            errors.push("rules", "Publish between 1 and 512 rules");
            return Err(errors);
        }
        let mut names = BTreeSet::new();
        let mut clauses = Vec::with_capacity(source.rules.len());
        for (i, rule) in source.rules.iter().enumerate() {
            let path = format!("rules[{i}].");
            if !tag(&rule.name) || !names.insert(&rule.name) {
                errors.push(format!("{path}name"), "Use a unique, valid rule identifier");
            }
            errors.tags(
                &path,
                &[
                    ("group", &rule.group),
                    ("instance", &rule.instance),
                    ("phase", &rule.phase),
                    ("release", &rule.release),
                ],
            );
            let c = &rule.when;
            let when = format!("{path}when.");
            let host = Host::compile(c.host.as_deref(), &format!("{when}host"), &mut errors);
            errors.tags(
                &when,
                &[
                    ("group", &c.group),
                    ("instance", &c.instance),
                    ("phase", &c.phase),
                    ("release", &c.release),
                    ("player_state", &c.player_state),
                    ("party_state", &c.party_state),
                ],
            );
            errors.list(&format!("{when}permissions"), &c.permissions, 64);
            if c.min_party_size == Some(0) {
                errors.push(format!("{when}min_party_size"), "Use at least one seat");
            }
            if c.max_party_size
                .is_some_and(|max| max < c.min_party_size.unwrap_or(1).max(1))
            {
                errors.push(
                    format!("{when}max_party_size"),
                    "Use at least the minimum party size",
                );
            }
            if c.protocol.is_some_and(|p| p <= 0) {
                errors.push(format!("{when}protocol"), "Use a positive protocol number");
            }
            for (field, requested, target) in [
                ("group", &c.group, &rule.group),
                ("instance", &c.instance, &rule.instance),
                ("phase", &c.phase, &rule.phase),
                ("release", &c.release, &rule.release),
            ] {
                if target.is_some()
                    && (rule.selection == Selection::Deny
                        || (requested.is_some() && target != requested))
                {
                    errors.push(
                        format!("{path}{field}"),
                        "Remove the conflicting destination constraint",
                    );
                }
            }
            clauses.push(Clause {
                host,
                rule: rule.clone(),
            });
        }
        errors.finish()?;
        Ok(Self { revision, clauses })
    }

    /// The publication applied to every decision from this snapshot.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Capture the validated routing rules for a trusted directory replica.
    pub fn rules(&self) -> RuleSet {
        RuleSet {
            rules: self
                .clauses
                .iter()
                .map(|clause| clause.rule.clone())
                .collect(),
        }
    }

    /// Whether the rule for this request leads to the group it names, as the
    /// address of a waiting room must. Free places are not looked at.
    pub fn leads_to_group(&self, request: &RouteRequest) -> bool {
        self.matched(request).is_some_and(|rule| {
            !matches!(rule.selection, Selection::Deny | Selection::Lobby)
                && (rule.group.is_none() || rule.group == request.group)
        })
    }

    pub(crate) fn matched(&self, request: &RouteRequest) -> Option<&Rule> {
        let host = request
            .host
            .strip_suffix('.')
            .unwrap_or(&request.host)
            .to_ascii_lowercase();
        self.clauses
            .iter()
            .find(|clause| clause.matches(&host, request))
            .map(|clause| &clause.rule)
    }
}
