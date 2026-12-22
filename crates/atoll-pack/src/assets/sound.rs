//! Single-stream Ogg Vorbis, following Vorbis I, appendix A.2. The final PCM
//! granule supplies the duration, checked against the number of audio packets.
//! Codebooks and audio samples are not decoded.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Diagnostics, Limits, invalid, take};

/// Audio properties read from Vorbis identification and Ogg page headers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SoundMetadata {
    /// Number of audio channels.
    pub channels: u8,
    /// Samples per second per channel.
    pub sample_rate: u32,
    /// Final PCM sample position per channel.
    pub samples: u64,
    /// Duration in milliseconds, rounded up.
    pub duration_ms: u64,
}

pub(crate) fn validate(mut bytes: &[u8], limits: &Limits) -> Result<SoundMetadata, Diagnostics> {
    let first = Page::read(&mut bytes).ok_or_else(|| invalid("invalid first Ogg page"))?;
    let id = first.body;
    if first.flags != 2
        || first.sequence != 0
        || first.granule != 0
        || first.laces != [30]
        || !id.starts_with(b"\x01vorbis\0\0\0\0")
        || id[29] != 1
        || !(6..=13).contains(&(id[28] & 15))
        || !((id[28] & 15)..=13).contains(&(id[28] >> 4))
    {
        return Err(invalid("invalid Vorbis identification header"));
    }
    let channels = id[11];
    let sample_rate = u32::from_le_bytes([id[12], id[13], id[14], id[15]]);
    if channels == 0 || channels > limits.max_channels {
        return Err(invalid("Vorbis channel count out of range"));
    }
    if sample_rate == 0 || !(limits.min_sample_rate..=limits.max_sample_rate).contains(&sample_rate)
    {
        return Err(invalid("Vorbis sample rate out of range"));
    }

    let (samples, packets) = scan_stream(bytes, first.serial)?;
    // Every packet after the first completes at least half a short block. The
    // end of the stream may trim less than one long block.
    let (short, long) = (1u64 << (id[28] & 15), 1u64 << (id[28] >> 4));
    let least = packets.saturating_sub(1).saturating_mul(short / 2);
    if samples < least.saturating_sub(long) {
        return Err(invalid("Vorbis length is too short for its audio packets"));
    }
    let duration = (u128::from(samples) * 1000).div_ceil(u128::from(sample_rate));
    if duration > u128::from(limits.max_duration_ms) {
        return Err(invalid("Vorbis duration exceeds the limit"));
    }
    Ok(SoundMetadata {
        channels,
        sample_rate,
        samples,
        duration_ms: duration as u64,
    })
}

enum Packet {
    Comment(Vec<u8>),
    Setup,
    Audio,
}

/// Final granule position and number of audio packets.
fn scan_stream(mut bytes: &[u8], serial: u32) -> Result<(u64, u64), Diagnostics> {
    let mut packet = Packet::Comment(Vec::new());
    let mut continued = false;
    let mut sequence = 1u32;
    let mut samples = 0;
    let mut packets = 0;
    while !bytes.is_empty() {
        let page = Page::read(&mut bytes).ok_or_else(|| invalid("invalid Ogg page or checksum"))?;
        // A single stream must have exactly one final page and no trailing data.
        let flags = u8::from(continued) | if bytes.is_empty() { 4 } else { 0 };
        if page.serial != serial || page.sequence != sequence || page.flags != flags {
            return Err(invalid("invalid Ogg page sequence, serial or flags"));
        }
        sequence = sequence.wrapping_add(1);

        let audio = matches!(packet, Packet::Audio);
        let mut completed = false;
        let mut body = page.body;
        for &length in page.laces {
            // Page::read verified the sum of all segment lengths.
            let (part, rest) = body.split_at(usize::from(length));
            body = rest;
            let end = length != 255;
            match &mut packet {
                Packet::Comment(data) => {
                    // Accumulate actual bytes only. Never reserve from a vendor
                    // length or a comment count supplied by the file.
                    if data.len() + part.len() > 1024 * 1024 {
                        return Err(invalid("Vorbis comments exceed 1 MiB"));
                    }
                    data.extend_from_slice(part);
                    if end {
                        check_comment(data).ok_or_else(|| invalid("invalid Vorbis comments"))?;
                        packet = Packet::Setup;
                    }
                }
                Packet::Setup => {
                    // Packet type, signature, codebook count and first sync word.
                    if !continued
                        && (!part.starts_with(b"\x05vorbis") || part.get(8..11) != Some(b"BCV"))
                    {
                        return Err(invalid("invalid Vorbis setup header"));
                    }
                    if end {
                        packet = Packet::Audio;
                    }
                }
                Packet::Audio => {
                    if !audio || (!continued && part.first().is_none_or(|b| b & 1 != 0)) {
                        return Err(invalid("invalid Vorbis audio packet boundary"));
                    }
                    packets += u64::from(end);
                }
            }
            continued = !end;
            completed |= end;
        }
        match (audio, completed, page.granule) {
            (false, _, 0) | (_, false, u64::MAX) => {}
            (true, true, pos) if pos >= samples && pos <= i64::MAX as u64 => samples = pos,
            _ => return Err(invalid("invalid Ogg granule position")),
        }
    }
    if continued || samples == 0 {
        return Err(invalid("missing or incomplete Vorbis audio"));
    }
    Ok((samples, packets))
}

fn check_comment(packet: &[u8]) -> Option<()> {
    let mut data = packet.strip_prefix(b"\x03vorbis")?;
    let vendor_len = u32::from_le_bytes(take(&mut data)?);
    data = data.get(vendor_len as usize..)?;
    let count = u32::from_le_bytes(take(&mut data)?);
    for _ in 0..count {
        let len = u32::from_le_bytes(take(&mut data)?);
        data = data.get(len as usize..)?;
    }
    (data.first()? & 1 == 1).then_some(())
}

struct Page<'a> {
    flags: u8,
    granule: u64,
    serial: u32,
    sequence: u32,
    laces: &'a [u8],
    body: &'a [u8],
}

impl<'a> Page<'a> {
    fn read(bytes: &mut &'a [u8]) -> Option<Self> {
        let start = *bytes;
        *bytes = bytes.strip_prefix(b"OggS\0")?;
        let flags = *bytes.split_off_first()?;
        let granule = u64::from_le_bytes(take(bytes)?);
        let serial = u32::from_le_bytes(take(bytes)?);
        let sequence = u32::from_le_bytes(take(bytes)?);
        let expected = u32::from_le_bytes(take(bytes)?);
        let count = *bytes.split_off_first()?;
        let laces = bytes.split_off(..usize::from(count))?;
        let len: usize = laces.iter().copied().map(usize::from).sum();
        let body = bytes.split_off(..len)?;
        if laces.is_empty() || checksum(&start[..start.len() - bytes.len()]) != expected {
            return None;
        }
        Some(Self {
            flags,
            granule,
            serial,
            sequence,
            laces,
            body,
        })
    }
}

// Ogg CRC-32 is unreflected with zero initial and final values. The checksum
// field itself counts as four zero bytes.
fn checksum(page: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { 0x04c1_1db7 };
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    let mut crc = 0u32;
    for &byte in page[..22].iter().chain(&[0; 4]).chain(&page[26..]) {
        crc = (crc << 8) ^ TABLE[usize::from((crc >> 24) as u8 ^ byte)];
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    // Original mono silence. libVorbis 1.3.7 identification/setup at 8000 Hz,
    // empty comments and five zero-coded packets, trimmed to 800 samples.
    const SHORT: &[u8] = include_bytes!("../../tests/fixtures/short.ogg");
    const FIRST_END: usize = 58;
    const AUDIO: usize = SHORT.len() - 37;

    fn seal(page: &mut [u8]) {
        let crc = checksum(page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
    }

    #[test]
    fn rejects_invalid_identification_even_with_valid_checksums() {
        for (offset, value) in [(0, 3), (7, 1), (11, 0), (11, 3), (28, 0x69), (29, 0)] {
            let mut file = SHORT.to_vec();
            file[28 + offset] = value;
            seal(&mut file[..FIRST_END]);
            assert!(validate(&file, &Limits::default()).is_err());
        }
        for rate in [0u32, 7999, 96_001] {
            let mut file = SHORT.to_vec();
            file[40..44].copy_from_slice(&rate.to_le_bytes());
            seal(&mut file[..FIRST_END]);
            assert!(validate(&file, &Limits::default()).is_err());
        }
    }

    #[test]
    fn duration_is_bounded_without_truncating_partial_milliseconds() -> Result<(), Diagnostics> {
        let limits = Limits {
            max_duration_ms: 100,
            ..Limits::default()
        };
        assert_eq!(validate(SHORT, &limits)?.duration_ms, 100);
        for pos in [0, 801, i64::MAX as u64, u64::MAX] {
            let mut file = SHORT.to_vec();
            file[AUDIO + 6..AUDIO + 14].copy_from_slice(&pos.to_le_bytes());
            seal(&mut file[AUDIO..]);
            assert!(validate(&file, &limits).is_err());
        }
        Ok(())
    }

    // The five packets of 512-sample blocks complete 1024 samples, of which the
    // end may trim fewer than 512.
    #[test]
    fn a_length_below_the_minimum_of_the_audio_packets_is_refused() {
        for (samples, valid) in [(1u64, false), (511, false), (512, true), (800, true)] {
            let mut file = SHORT.to_vec();
            file[AUDIO + 6..AUDIO + 14].copy_from_slice(&samples.to_le_bytes());
            seal(&mut file[AUDIO..]);
            let result = validate(&file, &Limits::default());
            assert_eq!(result.is_ok(), valid, "{samples}: {result:?}");
        }
    }

    #[test]
    fn rejects_truncation_corruption_and_chaining() {
        let limits = Limits::default();
        for end in 0..SHORT.len() {
            assert!(validate(&SHORT[..end], &limits).is_err());
        }
        let mut file = SHORT.to_vec();
        file[AUDIO + 32] ^= 2;
        assert!(validate(&file, &limits).is_err());
        assert!(validate(&[SHORT, SHORT].concat(), &limits).is_err());
        for offset in [5, 14, 18, 32] {
            let mut file = SHORT.to_vec();
            file[AUDIO + offset] ^= 1;
            seal(&mut file[AUDIO..]);
            assert!(validate(&file, &limits).is_err());
        }
    }

    #[test]
    fn rejects_forged_comment_lengths_and_setup_signature() {
        // The empty comment packet is 16 bytes, followed by setup.
        let body = FIRST_END + 27 + usize::from(SHORT[FIRST_END + 26]);
        for offset in [7, 11, 15, 16, 24] {
            let mut file = SHORT.to_vec();
            file[body + offset] ^= 0xff;
            seal(&mut file[FIRST_END..AUDIO]);
            assert!(validate(&file, &Limits::default()).is_err());
        }
    }

    #[test]
    fn setup_can_span_pages_but_requires_continuation() -> Result<(), Diagnostics> {
        let mut rest = &SHORT[FIRST_END..];
        let headers = Page::read(&mut rest).ok_or_else(|| invalid("bad fixture"))?;
        let split = usize::from(headers.laces[0]) + 255;
        let mut file = SHORT[..FIRST_END].to_vec();
        for (sequence, laces, body) in [
            (1u32, &headers.laces[..2], &headers.body[..split]),
            (2, &headers.laces[2..], &headers.body[split..]),
        ] {
            let mut page = SHORT[FIRST_END..FIRST_END + 27].to_vec();
            page[5] = u8::from(sequence == 2);
            page[18..22].copy_from_slice(&sequence.to_le_bytes());
            page[26] = laces.len() as u8;
            page.extend_from_slice(laces);
            page.extend_from_slice(body);
            seal(&mut page);
            file.extend(page);
        }
        let mut audio = rest.to_vec();
        audio[18..22].copy_from_slice(&3u32.to_le_bytes());
        seal(&mut audio);
        let audio_start = file.len();
        file.extend(audio);
        let limits = Limits::default();
        assert_eq!(validate(&file, &limits)?, validate(SHORT, &limits)?);
        let second = &mut file[FIRST_END + 29 + split..audio_start];
        second[5] = 0;
        seal(second);
        assert!(validate(&file, &limits).is_err());
        Ok(())
    }
}
