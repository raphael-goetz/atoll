//! In-band resource packs. The bot never follows a CDN URL or executes pack contents.

use std::{collections::BTreeMap, sync::Arc};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    Error, Result,
    codec::{Reader, WritePacket},
};

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PACKS: u32 = 1024;

/// How the test player answers the server's resource pack offer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PackPolicy {
    /// Decline the offered packs.
    Refuse,
    /// Simulate a client that already has the advertised versions.
    Cached,
    /// Begin downloading, then report a transfer failure.
    FailDownload,
    /// Request transfer information and wait without requesting any bytes.
    PauseDownload,
    /// Request the files over the game connection and verify their sizes and hashes.
    #[default]
    Download,
}

/// One resource pack advertised for this session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pack {
    /// Identifier in the pack manifest.
    pub uuid: Uuid,
    /// Version in the pack manifest.
    pub version: String,
    /// Expected archive length in bytes.
    pub size: u64,
    /// Address advertised by the server, empty for an in-band-only offer.
    pub url: String,
}

impl Pack {
    /// The UUID and version used in download requests and [`Packs::archives`].
    pub fn id(&self) -> String {
        format!("{}_{}", self.uuid, self.version)
    }
}

/// Resource packs in the current handshake. The bot retains at most 128 MiB of archives.
#[derive(Default, Clone)]
pub struct Packs {
    /// Whether the server requires the player to use its packs.
    pub required: bool,
    /// Packs in the order the server advertised them.
    pub offered: Vec<Pack>,
    /// Packs in the order the server asked the player to apply them.
    pub stack: Vec<Pack>,
    /// Complete, verified files by [`Pack::id`]. Empty for a simulated cache hit.
    pub archives: BTreeMap<String, Arc<[u8]>>,
    stage: Stage,
    downloads: BTreeMap<String, Download>,
}

impl std::fmt::Debug for Packs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Packs")
            .field("required", &self.required)
            .field("offered", &self.offered)
            .field("stack", &self.stack)
            .field("archives", &self.archives.keys())
            .field("stage", &self.stage)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Initial,
    Downloading,
    AwaitingStack,
    Refused,
    Complete,
}

#[derive(Clone)]
struct Download {
    pack: Pack,
    chunk_size: u32,
    hash: [u8; 32],
    bytes: Vec<u8>,
}

type Reply = (u32, Vec<u8>);

fn response(code: u32, name: &str, requested: &[Pack]) -> Reply {
    let mut body = Vec::new();
    body.var(code);
    body.string(name);
    if !requested.is_empty() {
        body.var(requested.len() as u32);
        for pack in requested {
            body.string(&pack.id());
        }
    }
    (8, body)
}

fn request(id: &str, index: u32) -> Reply {
    let mut body = Vec::new();
    body.string(id);
    body.extend(index.to_le_bytes());
    (84, body)
}

impl Packs {
    pub(super) fn receive(
        &mut self,
        policy: PackPolicy,
        id: u32,
        input: &mut Reader<'_>,
    ) -> Result<Option<Reply>> {
        let reply = match (id, self.stage) {
            (6, Stage::Initial | Stage::Complete) => Some(self.offer(input, policy)?),
            (82, Stage::Downloading) => {
                let request = self.begin(input)?;
                match policy {
                    PackPolicy::PauseDownload => None,
                    PackPolicy::FailDownload => {
                        self.downloads.clear();
                        Some(self.refuse())
                    }
                    _ => Some(request),
                }
            }
            (83, Stage::Downloading) => self.chunk(input)?,
            (7, Stage::AwaitingStack) => Some(self.apply(input)?),
            _ => return Err(Error::Invalid("unexpected resource pack packet")),
        };
        if !input.remaining().is_empty() {
            return Err(Error::Invalid("trailing resource pack data"));
        }
        Ok(reply)
    }

    fn offer(&mut self, input: &mut Reader<'_>, policy: PackPolicy) -> Result<Reply> {
        *self = Self::default();
        self.required = input.bool()?;
        input.take(3)?; // Add-ons, scripts, visual settings.
        input.uuid()?;
        input.bytes()?; // World template version.
        let count = input.var()?;
        if count > MAX_PACKS {
            return Err(Error::Invalid("too many resource packs"));
        }
        let mut budget = MAX_BYTES;
        for _ in 0..count {
            let mut pack = Pack {
                uuid: input.uuid()?,
                version: input.string()?,
                size: input.u64()?,
                url: String::new(),
            };
            if self.offered.iter().any(|other| other.uuid == pack.uuid) {
                return Err(Error::Invalid("duplicate resource pack"));
            }
            if !matches!(policy, PackPolicy::Refuse | PackPolicy::Cached) {
                budget = budget
                    .checked_sub(pack.size)
                    .ok_or(Error::Invalid("resource packs exceed download budget"))?;
            }
            input.bytes()?; // Content key.
            input.bytes()?; // Sub-pack.
            input.bytes()?; // Content identity.
            input.take(3)?; // Scripts, add-on, ray tracing.
            pack.url = input.string()?;
            self.offered.push(pack);
        }
        match policy {
            PackPolicy::Refuse if count > 0 => Ok(self.refuse()),
            PackPolicy::Download | PackPolicy::PauseDownload | PackPolicy::FailDownload
                if count > 0 =>
            {
                self.stage = Stage::Downloading;
                Ok(response(1, "sendpacks", &self.offered))
            }
            _ => Ok(self.have_all()),
        }
    }

    fn refuse(&mut self) -> Reply {
        self.stage = if self.required {
            Stage::Refused
        } else {
            Stage::AwaitingStack
        };
        response(0, "refused", &[])
    }

    fn begin(&mut self, input: &mut Reader<'_>) -> Result<Reply> {
        // A server can echo the requested UUID_version or use the bare UUID.
        let id = input.string()?;
        let pack = self
            .offered
            .iter()
            .find(|pack| id == pack.id() || id == pack.uuid.to_string())
            .ok_or(Error::Invalid("resource pack was not offered"))?;
        let chunk_size = input.u32()?;
        let count = input.u32()?;
        let size = input.u64()?;
        let hash = input
            .bytes()?
            .try_into()
            .map_err(|_| Error::Invalid("invalid resource pack hash length"))?;
        input.take(2)?; // Premium flag and type.
        if size == 0
            || size != pack.size
            || chunk_size == 0
            || size.div_ceil(u64::from(chunk_size)) != u64::from(count)
            || self.archives.contains_key(&pack.id())
            || self.downloads.values().any(|d| d.pack.uuid == pack.uuid)
        {
            return Err(Error::Invalid("invalid resource pack transfer"));
        }
        self.downloads.insert(
            id.clone(),
            Download {
                pack: pack.clone(),
                chunk_size,
                hash,
                bytes: Vec::new(),
            },
        );
        Ok(request(&id, 0))
    }

    fn chunk(&mut self, input: &mut Reader<'_>) -> Result<Option<Reply>> {
        let id = input.string()?;
        let index = input.u32()?;
        let offset = input.u64()?;
        let bytes = input.bytes()?;
        let transfer = self
            .downloads
            .get_mut(&id)
            .ok_or(Error::Invalid("unexpected resource pack chunk"))?;
        let chunk_size = u64::from(transfer.chunk_size);
        if offset != transfer.bytes.len() as u64
            || offset != u64::from(index) * chunk_size
            || bytes.len() as u64 != chunk_size.min(transfer.pack.size - offset)
        {
            return Err(Error::Invalid(
                "incorrect resource pack chunk position or size",
            ));
        }
        transfer.bytes.extend_from_slice(bytes);
        if transfer.bytes.len() as u64 != transfer.pack.size {
            return Ok(Some(request(&id, index + 1)));
        }
        if Sha256::digest(&transfer.bytes)[..] != transfer.hash {
            return Err(Error::Invalid("incorrect resource pack hash"));
        }
        self.archives.insert(
            transfer.pack.id(),
            std::mem::take(&mut transfer.bytes).into(),
        );
        self.downloads.remove(&id);
        Ok((self.archives.len() == self.offered.len()).then(|| self.have_all()))
    }

    fn have_all(&mut self) -> Reply {
        self.stage = Stage::AwaitingStack;
        response(2, "haveallpacks", &[])
    }

    fn apply(&mut self, input: &mut Reader<'_>) -> Result<Reply> {
        self.required |= input.bool()?;
        let count = input.var()?;
        if count as usize > self.offered.len()
            || (self.required && count as usize != self.offered.len())
        {
            return Err(Error::Invalid("too many packs in resource pack stack"));
        }
        let mut stack = Vec::new();
        for _ in 0..count {
            let uuid = Uuid::parse_str(&input.string()?)
                .map_err(|_| Error::Invalid("invalid resource pack UUID"))?;
            let version = input.string()?;
            input.bytes()?; // Sub-pack.
            let pack = self
                .offered
                .iter()
                .find(|p| p.uuid == uuid && p.version == version)
                .ok_or(Error::Invalid("resource pack version was not offered"))?;
            if stack.contains(pack) {
                return Err(Error::Invalid("duplicate resource pack in stack"));
            }
            stack.push(pack.clone());
        }
        input.bytes()?; // Base game version.
        for _ in 0..input.u32()? {
            input.bytes()?;
            input.bool()?;
        }
        input.take(2)?; // Experiments ever toggled and editor pack flags.
        self.stack = stack;
        self.stage = Stage::Complete;
        Ok(response(3, "completed", &[]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(ids: &[Uuid]) -> Vec<u8> {
        offer_with_size(ids, 5)
    }

    fn offer_with_size(ids: &[Uuid], size: u64) -> Vec<u8> {
        let mut body = vec![1, 0, 0, 0];
        body.uuid(Uuid::nil());
        body.string("");
        body.var(ids.len() as u32);
        for id in ids {
            body.uuid(*id);
            body.string("1.0.0");
            body.extend(size.to_le_bytes());
            body.extend([0; 6]);
            body.string("https://example.invalid/fixture");
        }
        body
    }

    fn stack(ids: &[Uuid]) -> Vec<u8> {
        let mut body = vec![1];
        body.var(ids.len() as u32);
        for id in ids {
            body.string(&id.to_string());
            body.string("1.0.0");
            body.string("");
        }
        body.string("1.26.70");
        body.extend([0; 6]);
        body
    }

    fn info(id: &str) -> Vec<u8> {
        let mut body = Vec::new();
        body.string(id);
        body.extend(3_u32.to_le_bytes());
        body.extend(2_u32.to_le_bytes());
        body.extend(5_u64.to_le_bytes());
        body.bytes(&Sha256::digest(b"atoll"));
        body.extend([0, 6]);
        body
    }

    fn chunk(id: &str, index: u32, data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.string(id);
        body.extend(index.to_le_bytes());
        body.extend((3 * u64::from(index)).to_le_bytes());
        body.bytes(data);
        body
    }

    fn recv(packs: &mut Packs, id: u32, body: &[u8]) -> Result<Option<Reply>> {
        packs.receive(PackPolicy::Download, id, &mut Reader::new(body))
    }

    #[test]
    fn waits_for_every_archive_before_accepting_the_ordered_stack() -> Result<()> {
        let mut packs = Packs::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let first = format!("{a}_1.0.0");
        let second = b.to_string();
        let Some((8, body)) = recv(&mut packs, 6, &offer(&[a, b]))? else {
            return Err(Error::Invalid("missing pack request"));
        };
        let mut request = Reader::new(&body);
        assert_eq!(request.var()?, 1);
        assert_eq!(request.string()?, "sendpacks");
        assert_eq!(request.var()?, 2);
        assert_eq!(request.string()?, first);
        assert_eq!(request.string()?, format!("{b}_1.0.0"));

        for id in [&first, &second] {
            for (index, reply) in [
                (0, recv(&mut packs, 82, &info(id))?),
                (1, recv(&mut packs, 83, &chunk(id, 0, b"ato"))?),
            ] {
                let Some((84, body)) = reply else {
                    return Err(Error::Invalid("missing chunk request"));
                };
                let mut reader = Reader::new(&body);
                assert_eq!(reader.string()?, *id);
                assert_eq!(reader.u32()?, index);
            }
        }
        assert!(packs.archives.is_empty());
        assert_eq!(recv(&mut packs, 83, &chunk(&second, 1, b"ll"))?, None);
        assert_eq!(
            recv(&mut packs, 83, &chunk(&first, 1, b"ll"))?,
            Some((8, b"\x02\x0chaveallpacks".to_vec()))
        );
        assert_eq!(
            recv(&mut packs, 7, &stack(&[b, a]))?,
            Some((8, b"\x03\x09completed".to_vec()))
        );
        assert_eq!(packs.stack[0].uuid, b);
        assert_eq!(packs.stack[1].uuid, a);
        for pack in &packs.stack {
            assert_eq!(packs.archives[&pack.id()].as_ref(), b"atoll");
        }
        Ok(())
    }

    #[test]
    fn incomplete_or_damaged_files_never_become_available() -> Result<()> {
        let a = Uuid::from_u128(1);
        let id = a.to_string();
        let mut packs = Packs::default();
        recv(&mut packs, 6, &offer(&[a]))?;
        recv(&mut packs, 82, &info(&id))?;
        assert!(recv(&mut packs, 83, &chunk(&id, 1, b"ll")).is_err());
        assert!(recv(&mut packs, 83, &chunk(&id, 0, b"at")).is_err());
        recv(&mut packs, 83, &chunk(&id, 0, b"ato"))?;
        assert!(recv(&mut packs, 7, &stack(&[a])).is_err());
        assert!(recv(&mut packs, 83, &chunk(&id, 1, b"xx")).is_err());
        assert!(packs.stack.is_empty());
        assert!(packs.archives.is_empty());
        Ok(())
    }

    #[test]
    fn checks_the_advertised_budget_and_transfer_size_before_requesting_data() -> Result<()> {
        let a = Uuid::from_u128(1);
        let mut packs = Packs::default();
        let oversized = offer_with_size(&[a], MAX_BYTES + 1);
        assert!(recv(&mut packs, 6, &oversized).is_err());
        recv(&mut packs, 6, &offer_with_size(&[a], 6))?;
        assert!(recv(&mut packs, 82, &info(&a.to_string())).is_err());
        assert!(packs.archives.is_empty());
        Ok(())
    }

    #[test]
    fn cached_refused_and_empty_offers_do_not_request_chunks() -> Result<()> {
        let a = Uuid::from_u128(1);
        let mut packs = Packs::default();
        assert_eq!(
            recv(&mut packs, 6, &offer(&[]))?,
            Some((8, b"\x02\x0chaveallpacks".to_vec()))
        );
        recv(&mut packs, 7, &stack(&[]))?;
        let body = offer(&[a]);
        assert_eq!(
            packs.receive(PackPolicy::Cached, 6, &mut Reader::new(&body))?,
            Some((8, b"\x02\x0chaveallpacks".to_vec()))
        );
        assert!(recv(&mut packs, 7, &stack(&[Uuid::nil()])).is_err());
        recv(&mut packs, 7, &stack(&[a]))?;
        assert!(packs.archives.is_empty());
        assert_eq!(packs.stack[0].url, "https://example.invalid/fixture");
        assert_eq!(
            packs.receive(PackPolicy::Refuse, 6, &mut Reader::new(&body))?,
            Some((8, b"\x00\x07refused".to_vec()))
        );
        assert!(recv(&mut packs, 7, &stack(&[a])).is_err());
        let mut optional = body;
        optional[0] = 0;
        let mut packs = Packs::default();
        packs.receive(PackPolicy::Refuse, 6, &mut Reader::new(&optional))?;
        let mut empty = stack(&[]);
        empty[0] = 0;
        assert_eq!(
            recv(&mut packs, 7, &empty)?,
            Some((8, b"\x03\x09completed".to_vec()))
        );
        Ok(())
    }
}
