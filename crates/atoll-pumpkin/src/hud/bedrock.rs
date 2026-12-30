//! Stock surfaces. A handle keeps its score or bar ID across value changes.
use super::{BosseventAction, Player, SIDEBAR, Shown, TextComponent, Uuid, bar_uuid};
use crate::bedrock_resources::line;
use pumpkin_core::net::bedrock::BedrockClient;
use pumpkin_protocol::{
    bedrock::client::{
        BOSS_EVENT_COLOUR_WHITE, BOSS_EVENT_OVERLAY_PROGRESS, CBossEvent, CRemoveObjective,
        CSetDisplayObjective, CSetScore, CSetTitle, ScoreEntry, TitleType,
    },
    codec::{var_int::VarInt, var_long::VarLong},
};

fn id(shown: &Shown) -> i64 {
    // Stay out of the positive ID range used by real actors.
    bar_uuid(&shown.handle).as_u128() as i64 | i64::MIN
}

pub(super) fn boss(client: &BedrockClient, player: &Player, uuid: Uuid, action: BosseventAction) {
    let boss = VarLong(uuid.as_u128() as i64 | i64::MIN);
    // Java white is 6. Bedrock inserts a second purple before white.
    let color_id = |color: i32| match color {
        0..=5 => color as u8,
        _ => BOSS_EVENT_COLOUR_WHITE,
    };
    let packet = match action {
        BosseventAction::Add {
            title,
            health,
            color,
            ..
        } => CBossEvent::show(
            boss,
            line(player, &title),
            health,
            color_id(color.0),
            BOSS_EVENT_OVERLAY_PROGRESS,
        ),
        BosseventAction::Remove => CBossEvent::hide(boss),
        BosseventAction::UpdateTile(title) => CBossEvent::update_title(boss, line(player, &title)),
        BosseventAction::UpdateHealth(progress) => CBossEvent::update_health(boss, progress),
        BosseventAction::UpdateStyle { color, .. } => {
            CBossEvent::update_properties(boss, color_id(color.0), BOSS_EVENT_OVERLAY_PROGRESS)
        }
        BosseventAction::UpdateFlags(_) => return,
    };
    client.try_enqueue_client_packet(&packet);
}

/// Stock Bedrock has no player-list caption slots. Keep both lines together
/// and update only the text of one connection-local bar.
pub(super) fn list(
    client: &BedrockClient,
    player: &Player,
    captions: Option<&[TextComponent; 2]>,
    fresh: bool,
) {
    let boss = VarLong(i64::MIN + 1);
    let Some(captions) = captions else {
        client.try_enqueue_client_packet(&CBossEvent::hide(boss));
        return;
    };
    let title = captions
        .iter()
        .map(|text| line(player, text))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let packet = if fresh {
        CBossEvent::show(
            boss,
            title,
            1.,
            BOSS_EVENT_COLOUR_WHITE,
            BOSS_EVENT_OVERLAY_PROGRESS,
        )
    } else {
        CBossEvent::update_title(boss, title)
    };
    client.try_enqueue_client_packet(&packet);
}

pub(super) fn sidebar(client: &BedrockClient) {
    client.try_enqueue_client_packet(&CSetDisplayObjective {
        display_slot_name: "sidebar".into(),
        objective_name: SIDEBAR.into(),
        objective_display_name: " ".into(),
        criteria_name: "dummy".into(),
        sort_order: VarInt(1),
    });
}

pub(super) fn score(client: &BedrockClient, shown: &Shown, row: Option<(i32, String)>) {
    let remove = row.is_none();
    let (value, label) = row.unwrap_or_default();
    client.try_enqueue_client_packet(&CSetScore {
        action: VarInt(i32::from(remove)),
        entries: vec![ScoreEntry {
            scoreboard_id: id(shown),
            objective_name: SIDEBAR.into(),
            score: VarInt(value),
            entry_type: VarInt(3),
            entity_unique_id: 0,
            custom_name: label,
        }],
    });
}

pub(super) fn remove_sidebar(client: &BedrockClient) {
    client.try_enqueue_client_packet(&CRemoveObjective {
        objective_name: SIDEBAR.into(),
    });
}

pub(super) fn card(
    client: &BedrockClient,
    player: &Player,
    [fade_in, stay, fade_out]: [i32; 3],
    title: &TextComponent,
    subtitle: &TextComponent,
) {
    client.try_enqueue_client_packet(&CSetTitle::new(
        TitleType::Times,
        String::new(),
        fade_in,
        stay,
        fade_out,
    ));
    // Always replace the subtitle, including when a previous owner had one.
    client.try_enqueue_client_packet(&CSetTitle::new(
        TitleType::Subtitle,
        line(player, subtitle),
        0,
        0,
        0,
    ));
    client.try_enqueue_client_packet(&CSetTitle::new(
        TitleType::Title,
        line(player, title),
        0,
        0,
        0,
    ));
}

pub(super) fn clear(client: &BedrockClient) {
    client.try_enqueue_client_packet(&CSetTitle::new(TitleType::Clear, String::new(), 0, 0, 0));
}

pub(super) fn action(client: &BedrockClient, player: &Player, text: &TextComponent) {
    client.try_enqueue_client_packet(&CSetTitle::new(
        TitleType::Actionbar,
        line(player, text),
        0,
        0,
        0,
    ));
}
