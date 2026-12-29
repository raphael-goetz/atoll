//! Native preview of the same transport used on the page. Stream to disk
//! so even the full voyage costs only a small, fixed amount of memory.

use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
};

use super::{BAR, Cue, Player, RATE, SCENES, Sound, TOTAL, synth::smooth};

pub(super) const CUES: [Sound; 16] = {
    use Sound::*;
    [
        Splash, Plop, Bubble, Step, Jump, Bell, Chime, Pop, Whoosh, Bird, Click, Lamp, Cheer,
        Sparkle, Wind, Block,
    ]
};

/// Write a 44.1 kHz stereo PCM preview of a scene, one [Sound] by name,
/// or `all` for the continuous 100-second journey through all nine scenes.
pub fn write_wav(name: &str, path: &Path) -> io::Result<()> {
    let effect = CUES
        .into_iter()
        .find(|cue| format!("{cue:?}").eq_ignore_ascii_case(name));
    if let Some(kind) = effect {
        let mut cue = Cue::action(kind, 551_391, 0.0, 0);
        let mut channel = super::space::Channel::default();
        return write(path, cue.length(), || {
            let v = channel.output(cue.sample(), 0.0);
            [v * smooth(cue.remaining() as f32 / 220.0); 2]
        });
    }
    if name != "all" && !SCENES.contains(&name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("expected all, a scene {SCENES:?} or a cue {CUES:?}"),
        ));
    }
    write(path, TOTAL, capture(name))
}

pub(super) fn capture(name: &str) -> impl FnMut() -> [f32; 2] {
    let tour = name == "all";
    let mut player = Player::new(if tour { "dawn" } else { name });
    // Play the closing phrase first to seed the feedback lines and carry
    // releases and surf through the splice, including the return to dusk.
    player.frame = TOTAL - 4 * BAR;
    player.next_tick = player.frame;
    let mut next = move || {
        if tour && player.frame.is_multiple_of(BAR) {
            let bar = player.frame / BAR;
            player.scene(if bar >= 38 {
                "title"
            } else {
                SCENES[(bar / 4).min(8) as usize]
            });
        }
        player.sample()
    };
    for _ in 0..4 * BAR {
        next();
    }
    next
}

fn write(path: &Path, samples: u32, mut sample: impl FnMut() -> [f32; 2]) -> io::Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    let bytes = 4 * samples;
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + bytes).to_le_bytes())?;
    out.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    out.write_all(&RATE.to_le_bytes())?;
    out.write_all(&(RATE * 4).to_le_bytes())?;
    out.write_all(b"\x04\0\x10\0data")?;
    out.write_all(&bytes.to_le_bytes())?;
    for _ in 0..samples {
        for channel in sample() {
            out.write_all(&((channel * 32767.0).round() as i16).to_le_bytes())?;
        }
    }
    out.flush()
}
