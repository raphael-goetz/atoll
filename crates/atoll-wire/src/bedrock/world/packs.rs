//! Single companion pack, offered by URL or transferred on the game connection.

use std::io;

use pumpkin_protocol::{
    bedrock::client::{
        CPlayStatus, CResourcePackChunkData, CResourcePackDataInfo, CResourcePackStackPacket,
        CResourcePacksInfo, Experiments, PackIdVersion, PackInfoData, PackInstanceId,
    },
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketReadSlice},
};
use uuid::Uuid;

use super::{encode, invalid, split};
use crate::bedrock::login::VERSION;

/// Immutable identity advertised to a single connection.
pub struct Resource<'a> {
    /// UUID and version from the downloaded manifest.
    pub uuid: Uuid,
    /// Semantic version string.
    pub version: &'a str,
    /// Must be applied before entering the world.
    pub required: bool,
    /// Compressed size in bytes.
    pub size: u64,
    /// Public address when the host is reachable.
    pub url: Option<&'a str>,
}

impl Resource<'_> {
    /// Finish sign-in and advertise the pack before sending StartGame.
    pub fn login(&self) -> io::Result<[Vec<u8>; 2]> {
        Ok([
            encode(&CPlayStatus::LoginSuccess)?,
            encode(&CResourcePacksInfo {
                resource_pack_required: self.required,
                has_addon_packs: false,
                has_scripts: false,
                force_disable_vibrant_visuals: false,
                world_template_id_and_version: PackIdVersion::new(Uuid::nil(), String::new()),
                resource_packs: vec![PackInfoData {
                    pack_id_version: PackIdVersion::new(self.uuid, self.version.into()),
                    pack_size: self.size,
                    content_key: String::new(),
                    subpack_name: String::new(),
                    content_identity: String::new(),
                    has_scripts: false,
                    is_addon_pack: false,
                    is_ray_tracing_capable: false,
                    cdn_url: self.url.unwrap_or_default().into(),
                }],
            })?,
        ])
    }

    /// Name exactly the pack that was offered, including on a cache hit.
    pub fn stack(&self) -> io::Result<Vec<u8>> {
        encode(&CResourcePackStackPacket {
            texture_pack_required: self.required,
            texture_pack_list: vec![PackInstanceId {
                pack_id: self.uuid.to_string(),
                version: self.version.into(),
                sub_pack_name: String::new(),
            }],
            base_game_version: VERSION.into(),
            experiments: Experiments::default(),
            editor_pack_types: CResourcePackStackPacket::EDITOR_PACK_NONE,
        })
    }

    /// Parameters and verification hash for in-band transfer.
    pub fn info(&self, id: &str, size: u32, count: u32, hash: [u8; 32]) -> io::Result<Vec<u8>> {
        encode(&CResourcePackDataInfo {
            pack_id: id.into(),
            max_chunk_size: size,
            chunk_count: count,
            compressed_pack_size: self.size,
            file_hash: hash.into(),
            is_premium: false,
            pack_type: CResourcePackDataInfo::TYPE_RESOURCES,
        })
    }
}

/// A verified slice of the advertised ZIP.
pub fn chunk(id: &str, index: u32, offset: u64, data: Vec<u8>) -> io::Result<Vec<u8>> {
    encode(&CResourcePackChunkData {
        pack_id: id.into(),
        chunk_index: index,
        data_offset: offset,
        data,
    })
}

/// Client messages during negotiation. IDs are borrowed until they are
/// checked against the trusted offer. Never allocate a client-sized list.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply<'a> {
    /// Refused or unable to download.
    Refuse,
    /// Ask for one advertised pack.
    Download(&'a str),
    /// Ask for one piece by zero-based index.
    Chunk(&'a str, u32),
    /// Ready to apply the stack.
    Ready,
    /// Applied the stack.
    Applied,
}

/// Ignore unrelated startup packets. Malformed transfer requests are terminal.
pub fn reply(packet: &[u8]) -> io::Result<Option<Reply<'_>>> {
    let (id, mut data) = split(packet)?;
    let result = match id {
        8 => {
            let code = VarUInt::read(&mut data)?.0;
            let _label = <&str>::read_slice(&mut data)?;
            match code {
                0 => Reply::Refuse,
                1 if VarUInt::read(&mut data)?.0 == 1 => {
                    Reply::Download(<&str>::read_slice(&mut data)?)
                }
                2 => Reply::Ready,
                3 => Reply::Applied,
                _ => return Err(invalid()),
            }
        }
        84 => Reply::Chunk(<&str>::read_slice(&mut data)?, u32::read(&mut data)?),
        _ => return Ok(None),
    };
    if !data.is_empty() {
        return Err(invalid());
    }
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_download_and_no_trailing_requests() -> io::Result<()> {
        assert_eq!(
            reply(b"\x08\x01\x09sendpacks\x01\x01a")?,
            Some(Reply::Download("a"))
        );
        assert_eq!(reply(b"\x54\x01a\x01\0\0\0")?, Some(Reply::Chunk("a", 1)));
        assert!(reply(b"\x08\x01\x09sendpacks\x02\x01a").is_err());
        assert!(reply(b"\x08\x03\x09completed\x01").is_err());
        assert!(reply(b"\x54\x01a\x01\0").is_err());
        Ok(())
    }
}
