//! Keep the native encoder out of ordinary xtask builds. Use a fixed stream
//! serial per file and measure the decoded peak, including codec overshoot.
use std::num::{NonZeroU8, NonZeroU32};

use anyhow::{Context, Result, ensure};
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisDecoder, VorbisEncoderBuilder};

use super::{Cue, PEAK, RATE};

fn wav(pcm: &[f32]) -> Vec<u8> {
    let len = (pcm.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(len as usize + 44);
    bytes.extend(b"RIFF");
    bytes.extend((36 + len).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    bytes.extend(1_u16.to_le_bytes()); // PCM
    bytes.extend(1_u16.to_le_bytes()); // mono
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 2).to_le_bytes());
    bytes.extend(2_u16.to_le_bytes());
    bytes.extend(16_u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(len.to_le_bytes());
    for x in pcm {
        bytes.extend(((x * 32767.).round() as i16).to_le_bytes());
    }
    bytes
}

impl Cue {
    pub(in super::super) fn ogg(&self) -> Result<Vec<u8>> {
        let source = wav(&self.samples());
        let hash = blake3::hash(self.key.as_bytes());
        let serial = i32::from_le_bytes(hash.as_bytes()[..4].try_into()?);
        let mut gain = 1.;
        let mut best = (f32::INFINITY, vec![]);
        for _ in 0..5 {
            let mut encoder = VorbisEncoderBuilder::new_with_serial(
                NonZeroU32::new(RATE).context("zero sample rate")?,
                NonZeroU8::MIN,
                Vec::new(),
                serial,
            )
            .bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr {
                target_quality: 0.72,
            })
            .build()?;
            let (pcm, remainder) = source[44..].as_chunks::<2>();
            ensure!(remainder.is_empty(), "incomplete PCM sample");
            for block in pcm.chunks(4096) {
                let samples: Vec<f32> = block
                    .iter()
                    .map(|&pair| f32::from(i16::from_le_bytes(pair)) * gain / 32768.)
                    .collect();
                encoder.encode_audio_block([&samples])?;
            }
            let bytes = encoder.finish()?;
            let peak = self.measure(&bytes)?;
            let error = (peak - PEAK as f32).abs();
            if error < best.0 {
                best = (error, bytes);
            }
            if error < 0.006 {
                break;
            }
            gain *= PEAK as f32 / peak;
        }
        ensure!(best.0 < 0.026, "{} exceeds the peak tolerance", self.key);
        Ok(best.1)
    }

    pub(in super::super) fn measure(&self, bytes: &[u8]) -> Result<f32> {
        let mut decoder = VorbisDecoder::<&[u8]>::new(bytes)?;
        ensure!(
            decoder.sampling_frequency().get() == RATE && decoder.channels().get() == 1,
            "expected mono at 44.1 kHz"
        );
        let mut decoded = Vec::with_capacity(self.len());
        while let Some(block) = decoder.decode_audio_block()? {
            decoded.extend_from_slice(block.samples()[0]);
        }
        ensure!(
            decoded.len() == self.len(),
            "{} has {} samples, expected {}",
            self.key,
            decoded.len(),
            self.len()
        );
        let end = decoded.len() - 1;
        let limit = if self.key == "hunt" { 0.035 } else { 0.003 };
        ensure!(
            decoded[0].abs() < limit
                && decoded[end].abs() < limit
                && (decoded[0] - decoded[end]).abs() < limit,
            "{} has a discontinuity at its ends",
            self.key
        );
        Ok(decoded.iter().fold(0.0_f32, |peak, x| peak.max(x.abs())))
    }
}
