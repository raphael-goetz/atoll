use atoll_content::AssetRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::{
    Kind, Limits, LocalePolicy, Localized, Problem, Rendered, Types, Value, Values, check_refresh,
    locale::CompiledText,
};

/// An independent two-line server description.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Motd {
    /// Pinned network language policy.
    pub locales: LocalePolicy,
    /// Minimum time between status refreshes in game ticks.
    #[schemars(range(min = 20, max = 1200))]
    pub refresh_ticks: u16,
    /// Exactly two independently localized lines.
    pub lines: [Localized; 2],
    /// Replacement when the host supplies `maintenance = true`.
    pub maintenance: Option<[Localized; 2]>,
}

type Lines = [CompiledText; 2];

fn compile_lines(
    lines: &[Localized; 2],
    locales: &LocalePolicy,
    types: &Types,
    path: &str,
) -> Result<Lines, Problem> {
    Ok([
        lines[0].compile(locales, types, &format!("{path}/0"), Limits::MOTD)?,
        lines[1].compile(locales, types, &format!("{path}/1"), Limits::MOTD)?,
    ])
}

fn select<'a, T>(
    normal: &'a T,
    maintenance: Option<&'a T>,
    values: &Values,
) -> Result<&'a T, Problem> {
    match values.get("maintenance") {
        None | Some(Value::Bool(false)) => Ok(normal),
        Some(Value::Bool(true)) => Ok(maintenance.unwrap_or(normal)),
        _ => Err(Problem::new(
            "/maintenance",
            "supply a boolean maintenance flag",
        )),
    }
}

/// Standalone status templates, parsed before activation.
#[derive(Clone, Debug)]
pub struct CompiledMotd {
    locales: LocalePolicy,
    refresh_ticks: u16,
    lines: Lines,
    maintenance: Option<Lines>,
}

/// One resolved two-line description.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MotdPreview {
    /// Interval between evaluations.
    pub refresh_ticks: u16,
    /// First and second lines with independent style roots.
    #[schemars(with = "[super::RenderedSchema; 2]")]
    pub lines: [Rendered; 2],
}

impl MotdPreview {
    fn render(
        lines: &Lines,
        locales: &LocalePolicy,
        refresh_ticks: u16,
        locale: &str,
        values: &Values,
    ) -> Result<Self, Problem> {
        Ok(Self {
            refresh_ticks,
            lines: [
                lines[0].render(locales, locale, values)?,
                lines[1].render(locales, locale, values)?,
            ],
        })
    }

    /// The Java status `description` component. No legacy formatting is needed.
    pub fn description(&self) -> Json {
        json!({"text":"", "extra":[self.lines[0].component, {"text":"\n"}, self.lines[1].component]})
    }
}

impl Motd {
    pub(super) fn compile(&self, types: &Types) -> Result<CompiledMotd, Problem> {
        self.locales.validate()?;
        check_refresh(self.refresh_ticks, 20)?;
        Ok(CompiledMotd {
            locales: self.locales.clone(),
            refresh_ticks: self.refresh_ticks,
            lines: compile_lines(&self.lines, &self.locales, types, "/lines")?,
            maintenance: self
                .maintenance
                .as_ref()
                .map(|lines| compile_lines(lines, &self.locales, types, "/maintenance"))
                .transpose()?,
        })
    }
}

impl CompiledMotd {
    /// Minimum time between evaluations in game ticks.
    pub fn refresh_ticks(&self) -> u16 {
        self.refresh_ticks
    }

    /// The entry's own default language, for a viewer without a known one.
    pub fn default_locale(&self) -> &str {
        &self.locales.network_default
    }

    /// Whether the entry has its own text for a closed network.
    pub fn has_maintenance(&self) -> bool {
        self.maintenance.is_some()
    }

    /// Select a maintenance variant and resolve the two lines.
    pub fn render(&self, locale: &str, values: &Values) -> Result<MotdPreview, Problem> {
        let lines = select(&self.lines, self.maintenance.as_ref(), values)?;
        MotdPreview::render(lines, &self.locales, self.refresh_ticks, locale, values)
    }
}

/// Status counts are presentation data. They cannot change admission limits.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayerCount {
    /// A registered public integer, typically `online` or `group_online`.
    pub online_binding: String,
    /// Maximum advertised to clients, independent of occupied or available seats.
    #[schemars(range(min = 1, max = i32::MAX))]
    pub display_max: u32,
}

/// A complete normal or maintenance presentation for the server browser.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    /// Two localized MOTD lines.
    pub lines: [Localized; 2],
    /// Optional PNG path and pinned content digest.
    pub icon: Option<AssetRef>,
    /// Omit for a hidden player count.
    pub players: Option<PlayerCount>,
    /// Localized display name. The actual protocol number belongs to the host.
    pub version: Localized,
}

/// Network status settings pinned together in one Kraken revision.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerList {
    /// Pinned network language policy.
    pub locales: LocalePolicy,
    /// Minimum time between evaluations in game ticks.
    #[schemars(range(min = 20, max = 1200))]
    pub refresh_ticks: u16,
    /// Default presentation.
    pub normal: Listing,
    /// Full replacement while the network is in maintenance.
    pub maintenance: Option<Listing>,
}

#[derive(Clone, Debug)]
struct CompiledListing {
    lines: Lines,
    icon: Option<AssetRef>,
    players: Option<PlayerCount>,
    version: CompiledText,
    path: &'static str,
}

impl Listing {
    fn compile(
        &self,
        locales: &LocalePolicy,
        types: &Types,
        path: &'static str,
    ) -> Result<CompiledListing, Problem> {
        if let Some(icon) = &self.icon
            && (!icon.path.path().ends_with(".png") || icon.path.as_str().len() > 256)
        {
            return Err(Problem::new(
                format!("{path}/icon/path"),
                "reference a PNG asset with a path of at most 256 bytes",
            ));
        }
        if let Some(players) = &self.players {
            if types.get(&players.online_binding) != Some(&Kind::Int) {
                return Err(Problem::new(
                    format!("{path}/players/online_binding"),
                    "select a public integer binding",
                ));
            }
            if !(1..=i32::MAX as u32).contains(&players.display_max) {
                return Err(Problem::new(
                    format!("{path}/players/display_max"),
                    "advertise a positive signed 32-bit maximum",
                ));
            }
        }
        Ok(CompiledListing {
            lines: compile_lines(&self.lines, locales, types, &format!("{path}/lines"))?,
            icon: self.icon.clone(),
            players: self.players.clone(),
            version: self.version.compile(
                locales,
                types,
                &format!("{path}/version"),
                Limits::new(1, 32, 160),
            )?,
            path,
        })
    }
}

/// Both server-list presentations, validated and compiled together.
#[derive(Clone, Debug)]
pub struct CompiledServerList {
    locales: LocalePolicy,
    refresh_ticks: u16,
    normal: CompiledListing,
    maintenance: Option<CompiledListing>,
}

/// Displayed player counts. The real count may exceed the advertised maximum.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct DisplayedPlayers {
    /// Current count from the selected provider.
    pub online: u32,
    /// Advertised maximum.
    pub max: u32,
}

/// The fields a status adapter needs, without any admission configuration.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ServerListPreview {
    /// Resolved description and refresh interval.
    pub motd: MotdPreview,
    /// Optional icon asset to resolve during staging.
    pub icon: Option<AssetRef>,
    /// Absent if the count is hidden.
    pub players: Option<DisplayedPlayers>,
    /// Resolved rich text for editor inspection.
    #[schemars(with = "super::RenderedSchema")]
    pub version: Rendered,
    /// Section-formatted string for Java's string-only `version.name`.
    pub version_name: String,
}

impl ServerList {
    pub(super) fn compile(&self, types: &Types) -> Result<CompiledServerList, Problem> {
        self.locales.validate()?;
        check_refresh(self.refresh_ticks, 20)?;
        Ok(CompiledServerList {
            locales: self.locales.clone(),
            refresh_ticks: self.refresh_ticks,
            normal: self.normal.compile(&self.locales, types, "/normal")?,
            maintenance: self
                .maintenance
                .as_ref()
                .map(|listing| listing.compile(&self.locales, types, "/maintenance"))
                .transpose()?,
        })
    }
}

impl CompiledServerList {
    /// Minimum time between evaluations in game ticks.
    pub fn refresh_ticks(&self) -> u16 {
        self.refresh_ticks
    }

    /// The entry's own default language, for a viewer without a known one.
    pub fn default_locale(&self) -> &str {
        &self.locales.network_default
    }

    /// Whether the entry has its own presentation for a closed network.
    pub fn has_maintenance(&self) -> bool {
        self.maintenance.is_some()
    }

    /// Resolve display counts, components and the string version label.
    pub fn render(&self, locale: &str, values: &Values) -> Result<ServerListPreview, Problem> {
        let listing = select(&self.normal, self.maintenance.as_ref(), values)?;
        let players = if let Some(count) = &listing.players {
            let online = match values.get(&count.online_binding) {
                Some(Value::Int(n)) if (0..=i64::from(i32::MAX)).contains(n) => *n as u32,
                _ => {
                    return Err(Problem::new(
                        format!("{}/players/online_binding", listing.path),
                        "supply a nonnegative signed 32-bit online count",
                    ));
                }
            };
            Some(DisplayedPlayers {
                online,
                max: count.display_max,
            })
        } else {
            None
        };
        let version = listing.version.render(&self.locales, locale, values)?;
        Ok(ServerListPreview {
            motd: MotdPreview::render(
                &listing.lines,
                &self.locales,
                self.refresh_ticks,
                locale,
                values,
            )?,
            icon: listing.icon.clone(),
            players,
            version_name: version.legacy(),
            version,
        })
    }
}
