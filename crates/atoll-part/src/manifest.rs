use std::collections::{BTreeMap, BTreeSet};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use toml::Spanned;

use crate::{
    Problem, name,
    page::{CREDENTIALS, LABEL, credentials},
    path, qualified,
};

/// One format, also used to check the part's host requirement. The Atoll
/// executable has its own version and may support several interfaces.
pub(crate) const FORMAT: u32 = 1;
/// Bound parser allocation, including malformed TOML before counting rows.
pub(crate) const MAX_MANIFEST: usize = 64 * 1024;

/// A pinned repository. An installer obtains bytes separately. A commit
/// identifies a checkout, while the lock verifies the files actually used.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Git {
    /// Public HTTPS repository address without credentials.
    pub url: String,
    /// Full lowercase Git object ID (SHA-1 or SHA-256).
    pub commit: String,
}

impl Git {
    /// Require a credential-free HTTPS address and a full lowercase commit ID.
    pub fn valid(&self) -> bool {
        self.url.len() <= 512
            && self
                .url
                .strip_prefix("https://")
                .and_then(|s| s.split_once('/'))
                .is_some_and(|(host, repo)| {
                    !host.is_empty()
                        && host
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
                        && path(repo)
                })
            && matches!(self.commit.len(), 40 | 64)
            && self
                .commit
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    }
}

/// A startup prerequisite. No rights flow along this edge.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// Permanent part identity.
    pub id: String,
    /// Accepted semantic versions.
    pub version: VersionReq,
    /// A folder can satisfy the requirement offline when no source is given.
    pub git: Option<Git>,
}

/// Replace one inner recipe at its stable step ID.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    /// Owner recipe.
    pub recipe: String,
    /// Permanent ID within that recipe.
    pub step: String,
    /// New recipe with the same ports.
    pub with: String,
}

/// A named contract implemented in place of another part. The provider
/// keeps its own identity and release in the lock.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StandIn {
    /// Identity accepted by consumers.
    pub id: String,
    /// Exact release of the contract satisfied by this implementation.
    pub version: Version,
}

/// A word that a click can send to this part, together with one entry. Every
/// place where players click offers the declared words by their label.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Word {
    /// Sent with the click, such as accept.
    pub name: String,
    /// What the click does, in words for the person who builds a menu.
    pub label: String,
    /// Type of the entry that the click belongs to.
    pub entry: String,
}

impl Word {
    /// Keep the whole label readable in one line of a picker.
    fn valid(&self) -> bool {
        name(&self.name)
            && self.name.len() <= 64
            && qualified(&self.entry)
            && (1..=LABEL).contains(&self.label.chars().count())
            && self.label.trim() == self.label
            && crate::list::plain(&self.label)
    }
}

/// Where a file attaches. The host checks the requested rights again on use.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Kind {
    /// Versioned content schema.
    Type {},
    /// Locale and message keys.
    Texts {},
    /// Resource pack file at a namespaced path.
    Pack {
        /// Destination relative to assets.
        target: String,
    },
    /// A conditional record, separate from authored content.
    State {
        /// Ordered key within this network. An empty list means one record.
        key: Vec<crate::Key>,
        /// Positive retention period after the record becomes inactive.
        retention_days: u32,
    },
    /// Schema of a redacted public event. Authorized readers can replay
    /// deliveries from a host cursor. Publishing is always a proposal.
    Event {
        /// Right checked at subscription, replay and delivery.
        right: String,
    },
    /// A guest loaded on a recipe or operation call.
    Service {
        /// Definition families to pin and supply.
        definitions: Vec<String>,
        /// Local names resolve under the component ID.
        functions: BTreeMap<String, crate::Function>,
    },
    /// A match component. A match recipe can call one or many such steps.
    Game {
        /// Typed settings supplied at match start.
        settings: String,
        /// Match-local functions, including the two lifecycle bindings.
        functions: BTreeMap<String, crate::Function>,
        /// Function invoked on creation.
        start: String,
        /// Function invoked once when the match ends.
        end: String,
        /// Named imports the host must authorize for the match.
        capabilities: BTreeSet<String>,
    },
    /// Host-evaluated, permissioned projection.
    Fact {},
    /// A named, individually authorized read or planned change.
    Operation {},
    /// Studio description, including forms.
    Page {},
    /// Rows that a player opens in the game, such as their own quests.
    List {
        /// Chat command that also opens it, without the slash.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// Saved connections and optional event subscription.
    Recipe {},
}

/// One permanent export and the relative file containing it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Contribution {
    /// Namespaced identity independent of filename and version.
    pub id: String,
    /// File in this folder.
    pub file: String,
    /// Place and contract.
    #[serde(flatten)]
    pub kind: Kind,
}

/// A parsed, checked description. Source lines are kept for resolution errors.
#[derive(Clone, Debug)]
pub struct Manifest {
    /// Permanent part identity.
    pub id: String,
    /// Exact release of this folder.
    pub version: Version,
    /// Compatible versions of the parts contract.
    pub host: VersionReq,
    /// Optional contract fulfilled by this part.
    pub stands_in: Option<StandIn>,
    /// Requested capabilities. Installation must grant them separately.
    pub rights: BTreeSet<String>,
    /// Words that clicks can send to this part, with their manifest lines.
    pub words: Vec<(usize, Word)>,
    /// Direct dependencies with their manifest lines.
    pub require: Vec<(usize, Dependency)>,
    /// Exports with their manifest lines.
    pub provide: Vec<(usize, Contribution)>,
    /// Proposed changes to named steps with their manifest lines.
    pub replace: Vec<(usize, Replacement)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default = "missing_header")]
    format: Spanned<toml::Value>,
    #[serde(default = "missing_header")]
    id: Spanned<toml::Value>,
    #[serde(default = "missing_header")]
    version: Spanned<toml::Value>,
    #[serde(default = "missing_header")]
    host: Spanned<toml::Value>,
    #[serde(rename = "stands-in")]
    stands_in: Option<StandIn>,
    #[serde(default)]
    rights: Vec<Spanned<toml::Value>>,
    #[serde(default)]
    words: Vec<Spanned<toml::Value>>,
    #[serde(default)]
    require: Vec<Spanned<toml::Value>>,
    #[serde(default)]
    provide: Vec<Spanned<toml::Value>>,
    #[serde(default)]
    replace: Vec<Spanned<toml::Value>>,
}

// An empty string is invalid for every header field. Report omissions at
// line one while still checking all declarations and their files.
fn missing_header() -> Spanned<toml::Value> {
    Spanned::new(0..0, toml::Value::String(String::new()))
}

fn string(value: &Spanned<toml::Value>) -> &str {
    value.get_ref().as_str().unwrap_or_default()
}

/// Parse bounded TOML and return all independently identifiable errors.
/// A syntax error that prevents reading the document is reported on its own.
pub fn parse(text: &str) -> Result<Manifest, Vec<Problem>> {
    let mut errors = crate::Problems::default();
    match read(text, &mut errors) {
        Some(part) if errors.is_empty() => Ok(part),
        _ => Err(errors.finish()),
    }
}

pub(crate) fn read(text: &str, errors: &mut crate::Problems) -> Option<Manifest> {
    if text.len() > MAX_MANIFEST {
        errors.push(Problem::manifest(1, "Keep part.toml within 64 KiB"));
        return None;
    }
    let line = |offset: usize| {
        1 + text.as_bytes()[..offset.min(text.len())]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
    };
    let raw: Raw = match toml::from_str(text) {
        Ok(raw) => raw,
        Err(e) => {
            errors.push(Problem::manifest(
                e.span().map_or(1, |s| line(s.start)),
                e.message(),
            ));
            return None;
        }
    };
    if raw.format.get_ref().as_integer() != Some(i64::from(FORMAT)) {
        errors.push(Problem::manifest(
            line(raw.format.span().start),
            "Use part format 1",
        ));
    }
    if !qualified(string(&raw.id)) {
        errors.push(Problem::manifest(
            line(raw.id.span().start),
            "Give the part a lowercase dotted ID such as trail.quests",
        ));
    }
    let version = Version::parse(string(&raw.version)).map_err(|_| {
        errors.push(Problem::manifest(
            line(raw.version.span().start),
            "Give an exact version such as 1.0.0",
        ));
    });
    let host = VersionReq::parse(string(&raw.host)).map_err(|_| {
        errors.push(Problem::manifest(
            line(raw.host.span().start),
            "Give a host version range such as ^1",
        ));
    });
    if let Ok(ref req) = host
        && !req.matches(&Version::new(1, 0, 0))
    {
        errors.push(Problem::manifest(
            line(raw.host.span().start),
            "This host provides parts 1.0.0. Choose a compatible part",
        ));
    }

    // Bound the permission review, graph fan-out, index and replacement diff.
    if raw.rights.len() > 64
        || raw.words.len() > 64
        || raw.require.len() > 32
        || raw.provide.len() > 128
        || raw.replace.len() > 64
    {
        errors.push(Problem::manifest(
            1,
            "Use at most 64 rights, 64 words, 32 dependencies, 128 contributions and 64 replacements",
        ));
        return None;
    }
    let mut rights = BTreeSet::new();
    for right in raw.rights {
        let n = line(right.span().start);
        let value = string(&right);
        if !qualified(value) || value.contains('-') || !rights.insert(value.to_owned()) {
            errors.push(Problem::manifest(
                n,
                "Request each right once with a dotted name",
            ));
        }
    }
    if let Some(alias) = &raw.stands_in
        && (!qualified(&alias.id) || alias.id == string(&raw.id))
    {
        errors.push(Problem::manifest(
            1,
            "Stand in for a different part with a dotted ID",
        ));
    }
    let words = rows::<Word>(raw.words, line, errors);
    let require = rows::<Dependency>(raw.require, line, errors);
    let provide = rows::<Contribution>(raw.provide, line, errors);
    let replace = rows::<Replacement>(raw.replace, line, errors);
    let mut declared = BTreeSet::new();
    for (n, word) in &words {
        if !word.valid() {
            errors.push(Problem::manifest(
                *n,
                format!("Give the word a short name such as accept, a label of 1 to {LABEL} characters that says what the click does and the type of its entry"),
            ));
        } else if credentials(&word.label) {
            errors.push(Problem::manifest(*n, CREDENTIALS));
        } else if !declared.insert((&word.entry, &word.name)) {
            errors.push(Problem::manifest(
                *n,
                format!("Declare {} once for {}", word.name, word.entry),
            ));
        }
    }
    let mut seen = BTreeSet::new();
    for (n, dep) in &require {
        if !qualified(&dep.id) || !seen.insert(&dep.id) {
            errors.push(Problem::manifest(
                *n,
                "Name each dependency once with a dotted ID",
            ));
        }
        if dep.git.as_ref().is_some_and(|git| !git.valid()) {
            errors.push(Problem::manifest(
                *n,
                "Give a public HTTPS Git address and a full lowercase commit ID",
            ));
        }
    }
    seen.clear();
    for (n, item) in &provide {
        if !qualified(&item.id) || !seen.insert(&item.id) {
            errors.push(Problem::manifest(
                *n,
                "Give each contribution its own dotted ID",
            ));
        }
        if !path(&item.file) || matches!(item.file.as_str(), "part.toml" | "part.lock") {
            errors.push(Problem::manifest(
                *n,
                "Name a relative file inside the part",
            ));
        }
        let message = match &item.kind {
            Kind::State { key, .. } if !valid_key(key) => {
                Some("Use up to eight named key parts and give only entries a definition")
            }
            Kind::State {
                retention_days: 0, ..
            } => Some("Give state a positive retention period in days"),
            Kind::Pack { target } if !path(target) || !target.contains('/') => {
                Some("Name the pack namespace and path")
            }
            Kind::List {
                command: Some(command),
            } if !name(command) || command.len() > 32 => Some(
                "Name the command with up to 32 lowercase letters, such as quests, without the slash",
            ),
            Kind::List {
                command: Some(command),
            } if credentials(command) => Some(CREDENTIALS),
            Kind::Game {
                settings,
                functions,
                start,
                end,
                ..
            } if !qualified(settings)
                || !functions.contains_key(start)
                || !functions.contains_key(end) =>
            {
                Some("Name the settings type and declared start and end functions")
            }
            Kind::Event { right } if !rights.contains(right) => {
                Some("Declare the event's read right in rights")
            }
            Kind::Service { definitions, .. } if !definitions.iter().all(|s| qualified(s)) => {
                Some("Use dotted IDs for definitions")
            }
            Kind::Service { functions, .. } | Kind::Game { functions, .. }
                if functions.is_empty()
                    || functions.len() > 128
                    || functions.keys().any(|f| !name(f)) =>
            {
                Some("Declare 1 to 128 functions with distinct local names")
            }
            _ => None,
        };
        if let Some(message) = message {
            errors.push(Problem::manifest(*n, message));
        }
    }
    for (n, binding) in &replace {
        if !qualified(&binding.recipe) || !name(&binding.step) || !qualified(&binding.with) {
            errors.push(Problem::manifest(
                *n,
                "Name a recipe, a permanent step and its replacement recipe",
            ));
        }
    }
    Some(Manifest {
        id: string(&raw.id).to_owned(),
        // Continue checking files after an invalid version. Invalid manifests
        // never leave the parser or folder checker as successful results.
        version: version.unwrap_or_else(|()| Version::new(0, 0, 0)),
        host: host.unwrap_or(VersionReq::STAR),
        stands_in: raw.stands_in,
        rights,
        words,
        require,
        provide,
        replace,
    })
}

// Deserialize each table separately. A bad declaration must not hide the rest.
fn rows<T: DeserializeOwned>(
    items: Vec<Spanned<toml::Value>>,
    line: impl Fn(usize) -> usize,
    errors: &mut crate::Problems,
) -> Vec<(usize, T)> {
    items
        .into_iter()
        .filter_map(|row| {
            let n = line(row.span().start);
            match row.into_inner().try_into() {
                Ok(value) => Some((n, value)),
                Err(e) => {
                    errors.push(Problem::manifest(n, e.message()));
                    None
                }
            }
        })
        .collect()
}

// Bound the number of columns needed for one ordered host index.
fn valid_key(key: &[crate::Key]) -> bool {
    let mut names = BTreeSet::new();
    key.len() <= 8
        && key.iter().all(|field| {
            name(&field.name)
                && names.insert(&field.name)
                && match field.kind {
                    crate::KeyKind::Entry => field.definition.as_deref().is_some_and(qualified),
                    _ => field.definition.is_none(),
                }
        })
}
