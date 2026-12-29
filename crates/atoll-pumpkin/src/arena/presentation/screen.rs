//! One connection owns each bar. Titles are borrowed and yield to scenes.

use atoll_types::play::{Bar, BarColor, TitleCard};
use pumpkin_core::entity::player::Player;
use pumpkin_protocol::{
    VarInt,
    java::client::play::{BosseventAction, CBossEvent},
};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

use crate::{Huds, arena::lock, hud};

const ACTION_TICKS: u64 = 60;
// Java starts fading the line after forty ticks. Only a picture alternative
// can ask to keep the action bar for longer than its ordinary lifetime.
const REFRESH_TICKS: u64 = 40;

struct ActionLine {
    owner: Uuid,
    until: u64,
    refresh: Option<(u64, String)>,
}

#[derive(Default)]
pub(super) struct Screen {
    title: Option<(Uuid, u64)>,
    next_picture: u64,
    action: Option<ActionLine>,
    bars: [Option<(Uuid, Bar, Option<u64>)>; 4],
}

fn color(value: BarColor) -> VarInt {
    VarInt(match value {
        BarColor::Pink => 0,
        BarColor::Blue => 1,
        BarColor::Red => 2,
        BarColor::Green => 3,
        BarColor::Yellow => 4,
        BarColor::Purple => 5,
        BarColor::White => 6,
    })
}

impl Screen {
    pub(super) fn title(
        &mut self,
        player: &Player,
        huds: Option<&Huds>,
        now: u64,
        card: Option<&TitleCard>,
    ) -> bool {
        let Some(card) = card else {
            self.clear_title(player, huds);
            return true;
        };
        self.card(
            player,
            now,
            [card.fade_in, card.stay, card.fade_out],
            TextComponent::text(card.text.clone()),
            TextComponent::text(card.subtitle.clone()),
        )
    }

    pub(super) fn picture(
        &mut self,
        player: &Player,
        huds: Option<&Huds>,
        now: u64,
        ticks: u32,
        fallback: &str,
        image: impl FnOnce() -> Option<TextComponent>,
    ) -> bool {
        if !(1..=200).contains(&ticks) || now < self.next_picture {
            return false;
        }
        if let Some(title) = image() {
            if !self.card(player, now, [0, ticks, 0], title, TextComponent::text("")) {
                return false;
            }
        } else {
            // A viewer declining a flash should not get a screenful of text
            // in its place. Keep the same expiry and the usual HUD ownership.
            self.notice(player, huds, now, fallback, u64::from(ticks));
        }
        // A guest cannot turn short title images into a strobe.
        self.next_picture = now.saturating_add(u64::from(ticks).max(100));
        true
    }

    fn card(
        &mut self,
        player: &Player,
        now: u64,
        times: [u32; 3],
        title: TextComponent,
        subtitle: TextComponent,
    ) -> bool {
        let mut current = lock(&player.title_owner);
        if current.is_some() && *current != self.title.map(|(owner, _)| owner) {
            // A live scene has the title. Do not write now or replay later.
            return false;
        }
        let owner = self.title.map_or_else(Uuid::new_v4, |(owner, _)| owner);
        let duration = times.into_iter().map(u64::from).sum::<u64>();
        self.title = Some((owner, now.saturating_add(duration)));
        *current = Some(owner);
        hud::write_card(player, times.map(|t| t as i32), &title, &subtitle);
        true
    }

    fn clear_title(&mut self, player: &Player, huds: Option<&Huds>) {
        if let Some((owner, _)) = self.title.take() {
            hud::restore_title(huds, player, owner, false);
        }
    }

    pub(super) fn action(&mut self, player: &Player, huds: Option<&Huds>, now: u64, text: &str) {
        self.notice(player, huds, now, text, ACTION_TICKS);
    }

    fn notice(&mut self, player: &Player, huds: Option<&Huds>, now: u64, text: &str, ticks: u64) {
        if text.is_empty() {
            self.clear_action(player, huds);
            return;
        }
        let owner = self
            .action
            .as_ref()
            .map_or_else(Uuid::new_v4, |line| line.owner);
        self.action = Some(ActionLine {
            owner,
            until: now.saturating_add(ticks),
            refresh: (ticks > ACTION_TICKS)
                .then(|| (now.saturating_add(REFRESH_TICKS), text.to_owned())),
        });
        hud::game_action(huds, player, owner, Some(text));
    }

    fn clear_action(&mut self, player: &Player, huds: Option<&Huds>) {
        if let Some(line) = self.action.take() {
            hud::game_action(huds, player, line.owner, None);
        }
    }

    pub(super) fn bar(&mut self, player: &Player, slot: u8, value: Option<&Bar>) -> bool {
        let Some(current) = self.bars.get_mut(usize::from(slot)) else {
            return false;
        };
        let Some(value) = value else {
            if let Some((id, ..)) = current.take()
                && crate::scenes::connected(player)
            {
                player.try_send_client_packet(&CBossEvent::new(&id, BosseventAction::Remove));
            }
            return true;
        };
        let id = current.as_ref().map_or_else(Uuid::new_v4, |(id, ..)| *id);
        let send = |action| {
            if crate::scenes::connected(player) {
                player.try_send_client_packet(&CBossEvent::new(&id, action));
            }
        };
        if let Some((_, old, _)) = current {
            if old.text != value.text {
                send(BosseventAction::UpdateTile(TextComponent::text(
                    value.text.clone(),
                )));
            }
            if old.progress != value.progress {
                send(BosseventAction::UpdateHealth(value.progress));
            }
            if old.color != value.color {
                send(BosseventAction::UpdateStyle {
                    color: color(value.color),
                    dividers: VarInt(0),
                });
            }
        } else {
            send(BosseventAction::Add {
                title: TextComponent::text(value.text.clone()),
                health: value.progress,
                color: color(value.color),
                division: VarInt(0),
                flags: 0,
            });
        }
        *current = Some((id, value.clone(), None));
        true
    }

    pub(super) fn end_round(&mut self, until: u64) {
        if let Some((_, deadline)) = &mut self.title {
            *deadline = (*deadline).min(until);
        }
        if let Some(line) = &mut self.action {
            line.until = line.until.min(until);
        }
        for (_, _, deadline) in self.bars.iter_mut().flatten() {
            deadline.get_or_insert(until);
        }
    }

    pub(super) fn tick(&mut self, player: &Player, huds: Option<&Huds>, now: u64) {
        for slot in 0..4 {
            if matches!(&self.bars[slot], Some((_, _, Some(until))) if now >= *until) {
                self.bar(player, slot as u8, None);
            }
        }
        if self.title.is_some_and(|(_, until)| now >= until) {
            self.clear_title(player, huds);
        }
        if let Some(line) = &mut self.action {
            if now >= line.until {
                self.clear_action(player, huds);
            } else if let Some((next, text)) = &mut line.refresh
                && now >= *next
            {
                hud::game_action(huds, player, line.owner, Some(text.as_str()));
                *next = now.saturating_add(REFRESH_TICKS);
            }
        }
    }

    pub(super) fn clear(&mut self, player: &Player, huds: Option<&Huds>) {
        self.clear_title(player, huds);
        self.clear_action(player, huds);
        for slot in 0..4 {
            self.bar(player, slot, None);
        }
    }
}
