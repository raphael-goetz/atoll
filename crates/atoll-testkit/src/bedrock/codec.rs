//! Bedrock game packets inside a reassembled NetherNet message.

use std::io::Write;

use flate2::{Compression, Decompress, FlushDecompress, Status, write::DeflateEncoder};
use uuid::Uuid;

use super::{Error, Result};

const MAX_BATCH: usize = 16 * 1024 * 1024;
const DEFLATE: u8 = 0;
const RAW: u8 = 0xff;

pub(super) trait WritePacket {
    fn var(&mut self, value: u32);
    fn signed(&mut self, value: i32);
    fn long(&mut self, value: u64);
    fn signed_long(&mut self, value: i64);
    fn bytes(&mut self, value: &[u8]);
    fn string(&mut self, value: &str);
    fn uuid(&mut self, value: Uuid);
    fn vec3(&mut self, value: [f32; 3]);
}

impl WritePacket for Vec<u8> {
    fn var(&mut self, value: u32) {
        self.long(u64::from(value));
    }

    fn signed(&mut self, value: i32) {
        self.signed_long(i64::from(value));
    }

    fn long(&mut self, mut value: u64) {
        while value >= 128 {
            self.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.push(value as u8);
    }

    fn signed_long(&mut self, value: i64) {
        self.long(((value << 1) ^ (value >> 63)) as u64);
    }

    fn bytes(&mut self, value: &[u8]) {
        self.var(value.len() as u32);
        self.extend_from_slice(value);
    }

    fn string(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }

    fn uuid(&mut self, value: Uuid) {
        self.extend_from_slice(value.as_bytes());
    }

    fn vec3(&mut self, value: [f32; 3]) {
        for component in value {
            self.extend(component.to_le_bytes());
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Reader<'a>(&'a [u8]);

macro_rules! little_endian {
    ($($name:ident),*) => {
        $(
            pub(super) fn $name(&mut self) -> Result<$name> {
                Ok($name::from_le_bytes(self.array()?))
            }
        )*
    };
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self(data)
    }

    pub(super) fn remaining(&self) -> &'a [u8] {
        self.0
    }

    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (data, rest) = self
            .0
            .split_at_checked(len)
            .ok_or(Error::Invalid("short Bedrock packet"))?;
        self.0 = rest;
        Ok(data)
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        bytes.copy_from_slice(self.take(N)?);
        Ok(bytes)
    }

    pub(super) fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn bool(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Invalid("invalid Bedrock boolean")),
        }
    }

    little_endian!(i8, u16, i16, u32, i32, i64, f32);

    pub(super) fn u64(&mut self) -> Result<u64> {
        Ok(self.i64()?.cast_unsigned())
    }

    fn unsigned(&mut self, bits: u32) -> Result<u64> {
        let mut value = 0;
        for shift in (0..bits).step_by(7) {
            let byte = self.byte()?;
            let payload = u64::from(byte & 0x7f);
            if bits - shift < 7 && payload >= 1 << (bits - shift) {
                break;
            }
            value |= payload << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Error::Invalid("Bedrock integer overflow"))
    }

    pub(super) fn var(&mut self) -> Result<u32> {
        Ok(self.unsigned(32)? as u32)
    }

    pub(super) fn long(&mut self) -> Result<u64> {
        self.unsigned(64)
    }

    pub(super) fn signed(&mut self) -> Result<i32> {
        let n = self.var()?;
        Ok((n >> 1) as i32 ^ -((n & 1) as i32))
    }

    pub(super) fn signed_long(&mut self) -> Result<i64> {
        let n = self.long()?;
        Ok((n >> 1) as i64 ^ -((n & 1) as i64))
    }

    pub(super) fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.var()? as usize;
        self.take(len)
    }

    pub(super) fn string(&mut self) -> Result<String> {
        std::str::from_utf8(self.bytes()?)
            .map(str::to_owned)
            .map_err(|_| Error::Invalid("invalid Bedrock text"))
    }

    pub(super) fn uuid(&mut self) -> Result<Uuid> {
        Ok(Uuid::from_bytes(self.array()?))
    }

    pub(super) fn vec3(&mut self) -> Result<[f32; 3]> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
}

// NetherNet omits the RakNet marker. Before NetworkSettings the first byte
// already belongs to the length of the first packet.
pub(super) fn encode(id: u32, body: &[u8], threshold: Option<usize>) -> Result<Vec<u8>> {
    if id > 0x3fff || body.len() > MAX_BATCH {
        return Err(Error::Invalid("invalid Bedrock game packet"));
    }
    let mut batch = Vec::with_capacity(body.len() + 8);
    let header_len = if id < 128 { 1 } else { 2 };
    batch.var(header_len + body.len() as u32);
    batch.var(id);
    batch.extend_from_slice(body);
    if batch.len() > MAX_BATCH {
        return Err(Error::Invalid("Bedrock batch too large"));
    }
    match threshold {
        None => Ok(batch),
        Some(limit) if limit == 0 || batch.len() < limit => {
            batch.insert(0, RAW);
            Ok(batch)
        }
        Some(_) => {
            let mut writer = DeflateEncoder::new(vec![DEFLATE], Compression::fast());
            writer.write_all(&batch)?;
            Ok(writer.finish()?)
        }
    }
}

pub(super) fn decode(frame: &[u8], negotiated: bool) -> Result<Vec<u8>> {
    let raw = match (negotiated, frame) {
        (false, raw) => raw,
        (true, [RAW, raw @ ..]) => raw,
        (true, [DEFLATE, compressed @ ..]) => return inflate(compressed),
        _ => return Err(Error::Invalid("unsupported Bedrock compression")),
    };
    if raw.is_empty() || raw.len() > MAX_BATCH {
        return Err(Error::Invalid("invalid Bedrock batch length"));
    }
    Ok(raw.to_vec())
}

fn inflate(compressed: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = Decompress::new(false);
    let mut batch = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let start = decoder.total_in() as usize;
        let status = decoder
            .decompress(&compressed[start..], &mut buffer, FlushDecompress::None)
            .map_err(|_| Error::Invalid("invalid Bedrock deflate stream"))?;
        let written = decoder.total_out() as usize - batch.len();
        if batch.len() + written > MAX_BATCH {
            return Err(Error::Invalid("Bedrock batch too large"));
        }
        batch.extend_from_slice(&buffer[..written]);
        let consumed = decoder.total_in() as usize;
        if status == Status::StreamEnd {
            if consumed != compressed.len() || batch.is_empty() {
                return Err(Error::Invalid("invalid Bedrock deflate length"));
            }
            return Ok(batch);
        }
        if written == 0 && consumed == start {
            return Err(Error::Invalid("incomplete Bedrock deflate stream"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_then_raw_and_compressed_batches() -> Result<()> {
        // RequestNetworkSettings (193), big-endian client protocol 2259.
        let settings = encode(193, &2259_i32.to_be_bytes(), None)?;
        assert_eq!(settings, [6, 0xc1, 1, 0, 0, 8, 0xd3]);
        assert_eq!(decode(&settings, false)?, settings);
        let raw = encode(9, b"ab", Some(5))?;
        assert_eq!(raw, [0xff, 3, 9, b'a', b'b']);
        assert_eq!(decode(&raw, true)?, &raw[1..]);
        let packet = encode(9, b"ab", Some(4))?;
        assert_eq!(packet[0], DEFLATE);
        assert_eq!(decode(&packet, true)?, &raw[1..]);
        // Raw deflate stored block containing two packets in one message.
        assert_eq!(
            decode(&[0, 1, 4, 0, 251, 255, 1, 2, 1, 3], true)?,
            [1, 2, 1, 3]
        );
        Ok(())
    }

    #[test]
    fn fixed_width_uuid_and_zigzag_extremes() -> Result<()> {
        let id = Uuid::from_u128(0x000102030405060708090a0b0c0d0e0f);
        let mut bytes = Vec::new();
        bytes.uuid(id);
        bytes.signed(-1);
        bytes.signed(1);
        bytes.signed(i32::MIN);
        bytes.signed_long(i64::MAX);
        bytes.long(u64::MAX);
        bytes.string("é");
        bytes.vec3([1.5, -2.0, 0.0]);
        assert_eq!(&bytes[..16], &(0..16_u8).collect::<Vec<_>>());
        assert_eq!(&bytes[16..18], &[1, 2]);
        let mut reader = Reader::new(&bytes);
        assert_eq!(reader.uuid()?, id);
        assert_eq!(reader.signed()?, -1);
        assert_eq!(reader.signed()?, 1);
        assert_eq!(reader.signed()?, i32::MIN);
        assert_eq!(reader.signed_long()?, i64::MAX);
        assert_eq!(reader.long()?, u64::MAX);
        assert_eq!(reader.string()?, "é");
        assert_eq!(reader.vec3()?, [1.5, -2.0, 0.0]);
        assert!(reader.remaining().is_empty());
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_overflowing_fields() {
        assert!(Reader::new(&[2, 1]).bytes().is_err());
        assert!(Reader::new(&[1, 0xff]).string().is_err());
        assert!(Reader::new(&[0x80; 5]).var().is_err());
        assert!(Reader::new(&[0xff, 0xff, 0xff, 0xff, 16]).var().is_err());
        let mut wide = [0x80; 10];
        wide[9] = 2;
        assert!(Reader::new(&wide).long().is_err());
        assert!(decode(&[1, 2], true).is_err());
        assert!(decode(&[0, 1, 4, 0, 251, 255, 1], true).is_err());
    }

    #[test]
    fn bounds_output_across_deflate_blocks() -> Result<()> {
        let mut writer = DeflateEncoder::new(vec![DEFLATE], Compression::fast());
        for _ in 0..MAX_BATCH / 8192 {
            writer.write_all(&[0; 8192])?;
        }
        writer.write_all(&[0])?;
        assert!(decode(&writer.finish()?, true).is_err());
        Ok(())
    }
}
