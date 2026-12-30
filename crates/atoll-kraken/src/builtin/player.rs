use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Limits, LocalePolicy, Localized, Problem, Rendered, Types, Value, Values, check_refresh,
    locale::CompiledText,
};

/// An exact typed comparison, e.g. `{"binding":"spectator","equals":false}`.
/// Presentation conditions never confer permissions.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// Registered viewer binding.
    pub binding: String,
    /// Compare the actual value against this literal, without coercion.
    pub equals: Value,
}

impl Condition {
    fn validate(&self, types: &Types, path: &str) -> Result<(), Problem> {
        let kind = types.get(&self.binding).ok_or_else(|| {
            Problem::new(
                format!("{path}/binding"),
                "select a registered viewer binding",
            )
        })?;
        if *kind != self.equals.kind() {
            return Err(Problem::new(
                format!("{path}/equals"),
                "match the binding's type",
            ));
        }
        if let Value::Text(value) = &self.equals
            && (value.len() > 64 || value.chars().any(char::is_control))
        {
            return Err(Problem::new(
                format!("{path}/equals"),
                "use at most 64 bytes of printable text",
            ));
        }
        Ok(())
    }

    fn matches(&self, values: &Values, path: &str) -> Result<bool, Problem> {
        match values.get(&self.binding) {
            Some(value) if value.kind() == self.equals.kind() => Ok(value == &self.equals),
            _ => Err(Problem::new(path, "supply the typed audience binding")),
        }
    }
}

/// One row in a sidebar. The array position determines its display order.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SidebarLine {
    /// Localized markup, including inline bindings.
    pub text: Localized,
    /// Hide only this row when the comparison fails.
    pub visible_if: Option<Condition>,
}

/// A viewer-specific sidebar of up to fifteen rows.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sidebar {
    /// Pinned network language policy.
    pub locales: LocalePolicy,
    /// Interval between evaluations in game ticks.
    #[schemars(range(min = 5, max = 1200))]
    pub refresh_ticks: u16,
    /// Hide the whole sidebar when the comparison fails.
    pub visible_if: Option<Condition>,
    /// Localized heading above the rows.
    pub title: Localized,
    /// Top to bottom, including any explicitly blank rows.
    #[schemars(length(min = 1, max = 15))]
    pub lines: Vec<SidebarLine>,
}

/// A validated sidebar held in a consumer snapshot.
#[derive(Clone, Debug)]
pub struct CompiledSidebar {
    locales: LocalePolicy,
    refresh_ticks: u16,
    visible_if: Option<Condition>,
    title: CompiledText,
    lines: Vec<(Option<Condition>, CompiledText)>,
}

/// Visible components, in display order, for one viewer.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct SidebarPreview {
    /// Interval between evaluations.
    pub refresh_ticks: u16,
    /// Resolved heading.
    #[schemars(with = "super::RenderedSchema")]
    pub title: Rendered,
    /// Only rows whose audience conditions passed.
    #[schemars(with = "Vec<super::RenderedSchema>")]
    pub lines: Vec<Rendered>,
}

impl Sidebar {
    pub(super) fn compile(&self, types: &Types) -> Result<CompiledSidebar, Problem> {
        self.locales.validate()?;
        check_refresh(self.refresh_ticks, 5)?;
        if !(1..=15).contains(&self.lines.len()) {
            return Err(Problem::new("/lines", "provide 1 to 15 sidebar lines"));
        }
        if let Some(condition) = &self.visible_if {
            condition.validate(types, "/visible_if")?;
        }
        let title = self
            .title
            .compile(&self.locales, types, "/title", Limits::new(1, 64, 192))?;
        let mut lines = Vec::with_capacity(self.lines.len());
        for (index, line) in self.lines.iter().enumerate() {
            if let Some(condition) = &line.visible_if {
                condition.validate(types, &format!("/lines/{index}/visible_if"))?;
            }
            let text = line.text.compile(
                &self.locales,
                types,
                &format!("/lines/{index}/text"),
                Limits::new(1, 64, 240),
            )?;
            lines.push((line.visible_if.clone(), text));
        }
        Ok(CompiledSidebar {
            locales: self.locales.clone(),
            refresh_ticks: self.refresh_ticks,
            visible_if: self.visible_if.clone(),
            title,
            lines,
        })
    }
}

impl CompiledSidebar {
    /// Interval in ticks between visibility checks, including while hidden.
    pub fn refresh_ticks(&self) -> u16 {
        self.refresh_ticks
    }

    /// Evaluate conditions before substituting row data. A hidden row needs
    /// only its condition input, never the values in its text.
    pub fn render(&self, locale: &str, values: &Values) -> Result<Option<SidebarPreview>, Problem> {
        if let Some(condition) = &self.visible_if
            && !condition.matches(values, "/visible_if/binding")?
        {
            return Ok(None);
        }
        let title = self.title.render(&self.locales, locale, values)?;
        let mut lines = Vec::with_capacity(self.lines.len());
        for (index, (condition, text)) in self.lines.iter().enumerate() {
            if let Some(condition) = condition
                && !condition.matches(values, &format!("/lines/{index}/visible_if/binding"))?
            {
                continue;
            }
            lines.push(text.render(&self.locales, locale, values)?);
        }
        Ok(Some(SidebarPreview {
            refresh_ticks: self.refresh_ticks,
            title,
            lines,
        }))
    }
}

/// Player list header, footer, name and rank ordering.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TabList {
    /// Pinned network language policy.
    pub locales: LocalePolicy,
    /// Interval between evaluations in game ticks.
    #[schemars(range(min = 5, max = 1200))]
    pub refresh_ticks: u16,
    /// Localized text above all columns.
    pub header: Localized,
    /// Localized text below all columns.
    pub footer: Localized,
    /// Localized name of one displayed player.
    pub name_format: Localized,
    /// Ordered rank keys, first to last. Unlisted ranks follow the last group.
    #[schemars(length(max = 64), extend("uniqueItems" = true))]
    pub sorting_groups: Vec<String>,
}

/// Parsed player list templates and ordering.
#[derive(Clone, Debug)]
pub struct CompiledTabList {
    locales: LocalePolicy,
    refresh_ticks: u16,
    header: CompiledText,
    footer: CompiledText,
    name_format: CompiledText,
    sorting_groups: Vec<String>,
}

/// Resolved header and footer with one sample player.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct TabListPreview {
    /// Interval between evaluations.
    pub refresh_ticks: u16,
    /// Text above the list.
    #[schemars(with = "super::RenderedSchema")]
    pub header: Rendered,
    /// Text below the list.
    #[schemars(with = "super::RenderedSchema")]
    pub footer: Rendered,
    /// Formatted player name.
    #[schemars(with = "super::RenderedSchema")]
    pub name: Rendered,
    /// Zero-based index of the matching rank group, or the trailing group.
    pub sort_index: usize,
}

impl TabList {
    pub(super) fn compile(&self, types: &Types) -> Result<CompiledTabList, Problem> {
        self.locales.validate()?;
        check_refresh(self.refresh_ticks, 5)?;
        if self.sorting_groups.len() > 64 {
            return Err(Problem::new(
                "/sorting_groups",
                "use at most 64 rank groups",
            ));
        }
        let mut seen = BTreeSet::new();
        for (index, group) in self.sorting_groups.iter().enumerate() {
            if group.len() > 32 || !crate::model::valid_component(group) || !seen.insert(group) {
                return Err(Problem::new(
                    format!("/sorting_groups/{index}"),
                    "use a distinct lowercase rank key of 1 to 32 bytes",
                ));
            }
        }
        let block = Limits::new(8, 256, 480);
        Ok(CompiledTabList {
            locales: self.locales.clone(),
            refresh_ticks: self.refresh_ticks,
            header: self
                .header
                .compile(&self.locales, types, "/header", block)?,
            footer: self
                .footer
                .compile(&self.locales, types, "/footer", block)?,
            name_format: self.name_format.compile(
                &self.locales,
                types,
                "/name_format",
                Limits::new(1, 48, 180),
            )?,
            sorting_groups: self.sorting_groups.clone(),
        })
    }
}

impl CompiledTabList {
    /// Minimum time between refreshes of these captions, in game ticks.
    pub fn refresh_ticks(&self) -> u16 {
        self.refresh_ticks
    }

    /// Resolve just the two viewer-specific captions. A server with a native
    /// roster does not need another player's profile or rank to show them.
    pub fn captions(&self, locale: &str, values: &Values) -> Result<[Rendered; 2], Problem> {
        Ok([
            self.header.render(&self.locales, locale, values)?,
            self.footer.render(&self.locales, locale, values)?,
        ])
    }

    /// Resolve components and the rank sort key without reading player state.
    pub fn render(&self, locale: &str, values: &Values) -> Result<TabListPreview, Problem> {
        let sort_index = if self.sorting_groups.is_empty() {
            0
        } else {
            let Some(Value::Text(rank)) = values.get("rank") else {
                return Err(Problem::new(
                    "/sorting_groups",
                    "supply the player's rank as text",
                ));
            };
            self.sorting_groups
                .iter()
                .position(|group| group == rank)
                .unwrap_or(self.sorting_groups.len())
        };
        let [header, footer] = self.captions(locale, values)?;
        Ok(TabListPreview {
            refresh_ticks: self.refresh_ticks,
            header,
            footer,
            name: self.name_format.render(&self.locales, locale, values)?,
            sort_index,
        })
    }
}
