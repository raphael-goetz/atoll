//! Decode the clientbound HUD packets a stock client renders: action bar,
//! titles, boss bars and the scoreboard sidebar. Test bots use this to check
//! what a viewer would see. Text is returned as plain text, custom font
//! glyphs included as their private-use characters.

use pumpkin_data::packet::{PacketId, clientbound::play as id};
use pumpkin_protocol::ser::{NetworkReadExt, NetworkReadSliceExt};
use uuid::Uuid;

use crate::{WireError, play::component, read_varint};

/// One decoded HUD packet.
#[derive(Clone, Debug, PartialEq)]
pub enum HudPacket {
    /// Header and footer around the native player list.
    PlayerList {
        /// Text above the players.
        header: String,
        /// Text below the players.
        footer: String,
    },
    /// Action bar overlay text.
    ActionBar(String),
    /// Main title line.
    Title(String),
    /// Subtitle line.
    Subtitle(String),
    /// Title and subtitle were cleared.
    ClearTitles,
    /// Title fade timings in ticks.
    TitleTimes {
        /// Fade in.
        fade_in: i32,
        /// Stay.
        stay: i32,
        /// Fade out.
        fade_out: i32,
    },
    /// A boss bar appeared with this title.
    BossAdded {
        /// Bar identity.
        uuid: Uuid,
        /// Title text.
        title: String,
    },
    /// A boss bar's title changed.
    BossTitle {
        /// Bar identity.
        uuid: Uuid,
        /// New title text.
        title: String,
    },
    /// A boss bar was removed.
    BossRemoved(Uuid),
    /// An objective was added (mode 0), removed (1) or updated (2).
    Objective {
        /// Objective name.
        name: String,
        /// Mode byte.
        mode: u8,
    },
    /// An objective is shown in a display slot (1 is the sidebar).
    DisplayObjective {
        /// Slot ID.
        slot: i32,
        /// Objective name, empty to clear the slot.
        name: String,
    },
    /// A score row was set.
    Score {
        /// Score holder.
        entry: String,
        /// Objective name.
        objective: String,
        /// Sort value.
        value: i32,
        /// Row text, when the server overrides the holder name.
        display: Option<String>,
    },
    /// A score row was removed.
    ResetScore {
        /// Score holder.
        entry: String,
        /// Objective, or every objective when absent.
        objective: Option<String>,
    },
}

fn string(input: &mut &[u8]) -> Result<String, WireError> {
    Ok(input
        .get_str_bounded_borrowed(32767)
        .map_err(WireError::codec)?
        .to_owned())
}

/// Decode a clientbound play packet, including its ID, if it is a HUD packet.
/// Trailing fields after the observed ones (such as number formats) are ignored.
pub fn decode(mut input: &[u8]) -> Result<Option<HudPacket>, WireError> {
    let packet_id = PacketId(read_varint(&mut input)?);
    let input = &mut input;
    Ok(Some(match packet_id {
        id::TAB_LIST => HudPacket::PlayerList {
            header: component(input)?,
            footer: component(input)?,
        },
        id::SET_ACTION_BAR_TEXT => HudPacket::ActionBar(component(input)?),
        id::SET_TITLE_TEXT => HudPacket::Title(component(input)?),
        id::SET_SUBTITLE_TEXT => HudPacket::Subtitle(component(input)?),
        id::CLEAR_TITLES => HudPacket::ClearTitles,
        id::SET_TITLES_ANIMATION => HudPacket::TitleTimes {
            fade_in: input.get_i32_be().map_err(WireError::codec)?,
            stay: input.get_i32_be().map_err(WireError::codec)?,
            fade_out: input.get_i32_be().map_err(WireError::codec)?,
        },
        id::BOSS_EVENT => {
            let uuid = input.get_uuid().map_err(WireError::codec)?;
            match read_varint(input)? {
                0 => HudPacket::BossAdded {
                    uuid,
                    title: component(input)?,
                },
                1 => HudPacket::BossRemoved(uuid),
                3 => HudPacket::BossTitle {
                    uuid,
                    title: component(input)?,
                },
                _ => return Ok(None),
            }
        }
        id::SET_OBJECTIVE => HudPacket::Objective {
            name: string(input)?,
            mode: input.get_u8().map_err(WireError::codec)?,
        },
        id::SET_DISPLAY_OBJECTIVE => HudPacket::DisplayObjective {
            slot: read_varint(input)?,
            name: string(input)?,
        },
        id::SET_SCORE => HudPacket::Score {
            entry: string(input)?,
            objective: string(input)?,
            value: read_varint(input)?,
            display: if input.get_bool().map_err(WireError::codec)? {
                Some(component(input)?)
            } else {
                None
            },
        },
        id::RESET_SCORE => HudPacket::ResetScore {
            entry: string(input)?,
            objective: if input.get_bool().map_err(WireError::codec)? {
                Some(string(input)?)
            } else {
                None
            },
        },
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::{
        NumberFormat, VarInt,
        java::client::play::{CActionBar, CResetScore, CUpdateScore},
    };
    use pumpkin_util::text::TextComponent;

    use super::*;
    use crate::encode;

    #[test]
    fn decodes_action_bar_and_sidebar_rows() -> Result<(), WireError> {
        let text = TextComponent::text("Coins 5");
        assert_eq!(
            decode(&encode(&CActionBar::new(&text))?)?,
            Some(HudPacket::ActionBar("Coins 5".into()))
        );
        let row = CUpdateScore::new(
            "row".into(),
            "atoll_hud".into(),
            VarInt(-1),
            Some(text),
            Some(NumberFormat::Blank),
        );
        assert_eq!(
            decode(&encode(&row)?)?,
            Some(HudPacket::Score {
                entry: "row".into(),
                objective: "atoll_hud".into(),
                value: -1,
                display: Some("Coins 5".into()),
            })
        );
        let reset = CResetScore::new("row".into(), Some("atoll_hud".into()));
        assert_eq!(
            decode(&encode(&reset)?)?,
            Some(HudPacket::ResetScore {
                entry: "row".into(),
                objective: Some("atoll_hud".into()),
            })
        );
        Ok(())
    }
}
