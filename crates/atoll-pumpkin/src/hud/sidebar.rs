//! One objective per viewer. Released rows use fixed positions above the
//! independent HUD handles. Changing a value never rebuilds the objective.
use super::{
    CDisplayObjective, CResetScore, CUpdateObjectives, CUpdateScore, HudDeliveryError, HudError,
    HudHandle, HudSurface, Huds, Json, Mode, NumberFormat, Player, PlayerId, RenderType, SIDEBAR,
    ScoreboardDisplaySlot, Shown, TextComponent, VarInt, Viewer, bar_uuid, bedrock, clear_sidebar,
    component, empty, row, send,
};
use crate::bedrock_resources::line;

const ROWS: usize = 15;

pub(super) struct Template {
    title: TextComponent,
    lines: Vec<TextComponent>,
}

impl Huds {
    /// Update the localized sidebar title and visible rows. None withdraws
    /// the template while leaving independently owned HUD rows intact.
    pub fn update_sidebars(
        &self,
        mut render: impl FnMut(PlayerId) -> Option<(Json, Vec<Json>)>,
    ) -> Result<(), HudDeliveryError> {
        self.update_visible(
            |player| {
                render(player).map(|(title, lines)| {
                    if lines.len() > ROWS {
                        return Err(HudError::Values);
                    }
                    Ok(Template {
                        title: component(title)?,
                        lines: lines.into_iter().map(component).collect::<Result<_, _>>()?,
                    })
                })
            },
            Viewer::template,
        )
    }
}

pub(super) enum Row<'a> {
    Handle(&'a HudHandle),
    Fixed(usize),
}

impl Row<'_> {
    pub(super) fn send(self, player: &Player, change: Option<(i32, &TextComponent)>) {
        if let Some(client) = player.client.bedrock() {
            let id = match self {
                Self::Handle(handle) => bar_uuid(handle).as_u128() as i64 | i64::MIN,
                Self::Fixed(index) => i64::MIN + 128 + index as i64,
            };
            bedrock::score(
                client,
                id,
                change.map(|(value, label)| (value, line(player, label))),
            );
            return;
        }
        let name = match self {
            Self::Handle(handle) => row(handle),
            Self::Fixed(index) => format!("atoll_line_{index}"),
        };
        if let Some((score, label)) = change {
            send(
                player,
                &CUpdateScore::new(
                    name,
                    SIDEBAR.into(),
                    VarInt(score),
                    Some(label.clone()),
                    Some(NumberFormat::Blank),
                ),
            );
        } else {
            send(player, &CResetScore::new(name, Some(SIDEBAR.into())));
        }
    }
}

impl Viewer {
    fn heading(&mut self, player: &Player, title: &TextComponent) {
        if let Some(client) = player.client.bedrock() {
            bedrock::sidebar(client, line(player, title));
        } else {
            let mode = if self.sent.sidebar {
                Mode::Update
            } else {
                Mode::Add
            };
            send(
                player,
                &CUpdateObjectives::new(
                    SIDEBAR.into(),
                    mode,
                    title.clone(),
                    RenderType::Integer,
                    Some(NumberFormat::Blank),
                ),
            );
            if !self.sent.sidebar {
                send(
                    player,
                    &CDisplayObjective::new(ScoreboardDisplaySlot::Sidebar, SIDEBAR.into()),
                );
            }
        }
        self.sent.sidebar = true;
    }

    pub(super) fn sidebar_row(&mut self, player: &Player, shown: &Shown) {
        if !self.sent.sidebar {
            self.heading(player, &empty());
        }
        let value = i32::try_from(shown.order).map_or(i32::MIN, |order| -order);
        Row::Handle(&shown.handle).send(player, Some((value, &shown.component)));
    }

    pub(super) fn template(&mut self, player: &Player, next: Option<Template>) {
        let old = self.sent.template.take();
        if old.is_none() && next.is_none() {
            return;
        }
        if next.is_none()
            && !self
                .shown
                .values()
                .any(|s| s.surface == HudSurface::Sidebar)
        {
            clear_sidebar(player);
            self.sent.sidebar = false;
            return;
        }
        if old.as_ref().map(|t| &t.title) != next.as_ref().map(|t| &t.title) {
            self.heading(player, next.as_ref().map_or(&empty(), |t| &t.title));
        }
        let before = old.as_ref().map_or(&[][..], |t| t.lines.as_slice());
        let after = next.as_ref().map_or(&[][..], |t| t.lines.as_slice());
        for index in 0..before.len().max(after.len()) {
            if before.get(index) != after.get(index) {
                let score = (ROWS - index) as i32;
                Row::Fixed(index).send(player, after.get(index).map(|label| (score, label)));
            }
        }
        self.sent.template = next;
    }
}
