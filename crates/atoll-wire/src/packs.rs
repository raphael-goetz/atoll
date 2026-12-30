//! Java resource packs in configuration and play. Use the packet table
//! for the current phase even when responding to a push from an earlier one.

use pumpkin_data::{packet::clientbound, translation::java};
use pumpkin_protocol::{
    VarInt,
    java::{
        client::{
            config::{CConfigAddResourcePack, CConfigRemoveResourcePack},
            play::{CAddResourcePack, CPlayDisconnect, CRemoveResourcePack},
        },
        server::{config::SConfigResourcePack, play::SPlayResourcePack},
    },
    ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt},
};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

use crate::{CURRENT_MC_VERSION, WireError, decode, encode, play::component, write_varint};

/// One clientbound resource pack offer, distinct from registry Known Packs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Push {
    /// Correlation ID for replies and targeted removal.
    pub uuid: Uuid,
    /// Public ZIP location.
    pub url: String,
    /// Java cache and download integrity hash.
    pub sha1: String,
    /// Whether this layer is mandatory.
    pub required: bool,
    /// Plain text of the optional confirmation prompt.
    pub prompt: Option<String>,
}

/// Offer a hosted ZIP to a client. The proxy registers this UUID before sending.
pub fn push(
    uuid: Uuid,
    url: &str,
    sha1: &str,
    required: bool,
    prompt: Option<&str>,
    in_play: bool,
) -> Result<Vec<u8>, WireError> {
    if sha1.len() != 40 || !sha1.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(WireError::Invalid("invalid resource pack SHA-1"));
    }
    let prompt = prompt.map(|text| TextComponent::text(text.to_owned()));
    if in_play {
        encode(&CAddResourcePack::new(&uuid, url, sha1, required, prompt))
    } else {
        encode(&CConfigAddResourcePack::new(
            &uuid, url, sha1, required, prompt,
        ))
    }
}

/// Remove just the identified push, retaining other layers in the stack.
pub fn pop(uuid: Uuid, in_play: bool) -> Result<Vec<u8>, WireError> {
    if in_play {
        encode(&CRemoveResourcePack::new(Some(&uuid)))
    } else {
        encode(&CConfigRemoveResourcePack::new(Some(&uuid)))
    }
}

pub(crate) fn read_push(input: &mut &[u8]) -> Result<Push, WireError> {
    Ok(Push {
        uuid: input.get_uuid().map_err(WireError::codec)?,
        url: input
            .get_str_borrowed()
            .map_err(WireError::codec)?
            .to_owned(),
        sha1: input
            .get_str_bounded_borrowed(40)
            .map_err(WireError::codec)?
            .to_owned(),
        required: input.get_bool().map_err(WireError::codec)?,
        prompt: input
            .get_bool()
            .map_err(WireError::codec)?
            .then(|| component(input))
            .transpose()?,
    })
}

pub(crate) fn read_pop(input: &mut &[u8]) -> Result<Option<Uuid>, WireError> {
    input
        .get_bool()
        .map_err(WireError::codec)?
        .then(|| input.get_uuid().map_err(WireError::codec))
        .transpose()
}

/// Client resource pack status. Only `Loaded` confirms application.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    /// Applied, including a successful load from the cache.
    Loaded,
    /// The player refused the offer.
    Declined,
    /// The download failed.
    FailedDownload,
    /// The player agreed to download.
    Accepted,
    /// The archive is available, but has yet to load.
    Downloaded,
    /// The client rejected the URL.
    InvalidUrl,
    /// Reloading resources failed.
    FailedReload,
    /// The client discarded the offer.
    Discarded,
    /// Unrecognized status retained for the session's failure policy.
    Unknown(i32),
}

// Both packet tables use the same Java enum ordinals.
const STATUSES: [Status; 8] = [
    Status::Loaded,
    Status::Declined,
    Status::FailedDownload,
    Status::Accepted,
    Status::Downloaded,
    Status::InvalidUrl,
    Status::FailedReload,
    Status::Discarded,
];

/// Encode a client report for the push with this UUID.
pub fn response(uuid: Uuid, status: Status, in_play: bool) -> Result<Vec<u8>, WireError> {
    let code = match status {
        Status::Unknown(code) if STATUSES.get(code as usize).is_none() => code,
        _ => STATUSES
            .iter()
            .position(|known| *known == status)
            .ok_or(WireError::Invalid("ambiguous resource pack status"))? as i32,
    };
    let result = VarInt(code);
    if in_play {
        encode(&SPlayResourcePack { uuid, result })
    } else {
        encode(&SConfigResourcePack { uuid, result })
    }
}

pub(crate) fn read_response(packet: &[u8], in_play: bool) -> Result<(Uuid, Status), WireError> {
    let (uuid, code) = if in_play {
        let report = decode::<SPlayResourcePack>(packet)?;
        (report.uuid, report.result.0)
    } else {
        let report = decode::<SConfigResourcePack>(packet)?;
        (report.uuid, report.result.0)
    };
    let status = STATUSES
        .get(code as usize)
        .copied()
        .unwrap_or(Status::Unknown(code));
    Ok((uuid, status))
}

fn disconnect_key(declined: bool) -> &'static str {
    if declined {
        java::MULTIPLAYER_REQUIREDTEXTUREPROMPT_DISCONNECT
    } else {
        java::MULTIPLAYER_TEXTUREPROMPT_FAILURE_LINE1
    }
}

/// Render the same reason for a Bedrock disconnect, which takes plain text.
pub fn disconnect_text(declined: bool, language: &str) -> String {
    use pumpkin_util::translation::{Locale, get_translation};
    get_translation(
        &format!("minecraft:{}", disconnect_key(declined)),
        language.parse().unwrap_or(Locale::EnUs),
    )
}

/// Explain a required pack refusal or application failure in the client's own language.
pub fn disconnect(declined: bool, in_play: bool) -> Result<Vec<u8>, WireError> {
    let key = disconnect_key(declined);
    #[allow(deprecated)] // The replacement macro requires a direct pumpkin-macros dependency.
    let reason = TextComponent::translate(key, []);
    if in_play {
        return encode(&CPlayDisconnect::new(&reason));
    }
    // Pumpkin's configuration constructor only accepts literal text.
    let mut packet = Vec::new();
    write_varint(&mut packet, clientbound::config::DISCONNECT.0)?;
    packet
        .write_component(&reason, &CURRENT_MC_VERSION)
        .map_err(WireError::codec)?;
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use pumpkin_util::text::TextContent;

    use super::*;
    use crate::{
        ConfigPacket, PlayPacket, decode_config, decode_play, read_varint,
        switch::{self, BackendPacket, ClientPacket, ClientState},
    };

    #[test]
    fn both_packet_tables_preserve_offer_and_targeted_removal() -> Result<(), WireError> {
        let uuid = Uuid::from_u128(17);
        let url = "https://packs.example/pack.zip";
        let sha1 = "abcd".repeat(10);
        for (required, prompt) in [(true, Some("Insel laden?")), (false, None)] {
            let offer = Push {
                uuid,
                url: url.into(),
                sha1: sha1.clone(),
                required,
                prompt: prompt.map(str::to_owned),
            };
            let config = push(uuid, url, &sha1, required, prompt, false)?;
            let play = push(uuid, url, &sha1, required, prompt, true)?;
            assert_ne!(config, play);
            assert_eq!(
                decode_config(&config)?,
                ConfigPacket::PackPush(offer.clone())
            );
            assert_eq!(decode_play(&play)?, PlayPacket::PackPush(offer));
            assert_eq!(
                switch::backend(&config, false)?,
                BackendPacket::ResourcePack
            );
            assert_eq!(switch::backend(&play, true)?, BackendPacket::ResourcePack);
            assert!(decode_config(&config[..config.len() - 1]).is_err());
            assert!(decode_play(&play[..play.len() - 1]).is_err());
        }
        assert!(push(uuid, url, "bad", true, None, false).is_err());
        let config = pop(uuid, false)?;
        let play = pop(uuid, true)?;
        assert_eq!(decode_config(&config)?, ConfigPacket::PackPop(Some(uuid)));
        assert_eq!(decode_play(&play)?, PlayPacket::PackPop(Some(uuid)));
        assert_eq!(
            switch::backend(&config, false)?,
            BackendPacket::ResourcePack
        );
        assert_eq!(switch::backend(&play, true)?, BackendPacket::ResourcePack);
        assert_eq!(
            decode_play(&encode(&CRemoveResourcePack::new(None))?)?,
            PlayPacket::PackPop(None)
        );
        Ok(())
    }

    #[test]
    fn both_phases_preserve_the_pinned_client_status_codes() -> Result<(), WireError> {
        use pumpkin_protocol::java::server::play::PlayResourcePackResult as Pinned;

        let mut state = ClientState::default();
        let uuid = Uuid::from_u128(72);
        for in_play in [false, true] {
            for (status, expected) in [
                (Status::Accepted, Pinned::Accepted),
                (Status::Downloaded, Pinned::Downloaded),
                (Status::Loaded, Pinned::DownloadSuccess),
                (Status::Declined, Pinned::Declined),
                (Status::InvalidUrl, Pinned::InvalidUrl),
                (Status::FailedDownload, Pinned::DownloadFail),
                (Status::FailedReload, Pinned::ReloadFailed),
                (Status::Discarded, Pinned::Discarded),
                (Status::Unknown(-1), Pinned::Unknown(-1)),
                (Status::Unknown(42), Pinned::Unknown(42)),
            ] {
                let mut packet = response(uuid, status, in_play)?;
                let result = if in_play {
                    decode::<SPlayResourcePack>(&packet)?.result
                } else {
                    decode::<SConfigResourcePack>(&packet)?.result
                };
                assert_eq!(
                    SPlayResourcePack { uuid, result }.response_result(),
                    expected
                );
                assert_eq!(
                    state.observe(&packet, in_play)?,
                    ClientPacket::PackResponse { uuid, status }
                );
                assert!(state.observe(&packet[..packet.len() - 1], in_play).is_err());
                packet.push(0);
                assert!(state.observe(&packet, in_play).is_err());
            }
            assert!(response(uuid, Status::Unknown(0), in_play).is_err());
        }
        Ok(())
    }

    #[test]
    fn refusal_and_failure_are_client_translated() -> Result<(), WireError> {
        for in_play in [false, true] {
            for (declined, key) in [
                (true, java::MULTIPLAYER_REQUIREDTEXTUREPROMPT_DISCONNECT),
                (false, java::MULTIPLAYER_TEXTUREPROMPT_FAILURE_LINE1),
            ] {
                let packet = disconnect(declined, in_play)?;
                assert_eq!(
                    switch::backend(&packet, in_play)?,
                    BackendPacket::Disconnect { recoverable: false }
                );
                let mut input = packet.as_slice();
                read_varint(&mut input)?;
                let reason = input
                    .get_component(&CURRENT_MC_VERSION)
                    .map_err(WireError::codec)?;
                assert!(
                    matches!(reason.0.content.as_ref(), TextContent::Translate { translate, .. } if translate == key)
                );
                assert!(input.is_empty());
            }
        }
        Ok(())
    }
}
