use super::{Error, Event, Reader, Result, State, block_pos, remember};

/// The objective currently displayed on the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sidebar {
    /// Key in [`State::scores`].
    pub objective: String,
    /// Heading shown above the rows.
    pub title: String,
    /// Bedrock sorting order, zero for ascending.
    pub order: i32,
}

/// A named line or the score of a player or entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Score {
    /// Numeric value.
    pub value: i32,
    /// Text of a synthetic row.
    pub label: Option<String>,
    /// Persistent actor ID for a player or entity score.
    pub actor: Option<i64>,
}

/// A visible boss bar.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// Unfiltered display text.
    pub title: String,
    /// Filled fraction.
    pub progress: f32,
    /// Color code.
    pub color: u8,
    /// Overlay style.
    pub overlay: u8,
}

/// Latest texts and animation timing. No client-side expiry timer is simulated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Titles {
    /// Main title.
    pub title: String,
    /// Smaller line underneath the title.
    pub subtitle: String,
    /// Text above the hotbar.
    pub actionbar: String,
    /// Last fade-in, stay and fade-out times in ticks.
    pub times: Option<[i32; 3]>,
}

/// A positional sound the server asked the client to play.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    /// Sound identifier or level sound event.
    pub name: String,
    /// Sound source in blocks.
    pub position: [f32; 3],
    /// Requested gain before the recording's own multiplier.
    pub volume: f32,
    /// Requested pitch before the recording's own multiplier.
    pub pitch: f32,
    /// Runtime ID for a moving sound.
    pub attached: Option<u64>,
}

impl State {
    pub(super) fn observe_hud(&mut self, id: u32, input: &mut Reader<'_>) -> Result<Option<Event>> {
        match id {
            9 => {
                input.bool()?; // translation
                input.byte()?; // category
                let kind = input.byte()?;
                if matches!(kind, 1 | 7 | 8) {
                    input.bytes()?;
                } // sender
                let mut text = input.string()?;
                if matches!(kind, 2..=4) {
                    for _ in 0..input.var()? {
                        text.push(' ');
                        text.push_str(&input.string()?);
                    }
                }
                remember(&mut self.chat, text.clone());
                return Ok(Some(Event::Chat { text }));
            }
            74 => {
                let boss = input.signed_long()?;
                let action = input.byte()?;
                let title = input.string()?;
                input.bytes()?; // filtered title
                let progress = input.f32()?;
                let color = input.byte()?;
                let overlay = input.byte()?;
                if action == 0 {
                    self.bars.insert(
                        boss,
                        Bar {
                            title,
                            progress,
                            color,
                            overlay,
                        },
                    );
                } else if action == 2 {
                    self.bars.remove(&boss);
                } else if let Some(bar) = self.bars.get_mut(&boss) {
                    match action {
                        4 => bar.progress = progress,
                        5 => bar.title = title,
                        6 | 7 => {
                            bar.color = color;
                            bar.overlay = overlay;
                        }
                        _ => return Ok(None),
                    }
                }
            }
            86 | 123 | 331 => {
                if id == 331 {
                    for _ in 0..3 {
                        input.bytes()?;
                    } // content metadata
                }
                let name = input.string()?;
                let position = if id == 123 {
                    let position = input.vec3()?;
                    input.signed()?; // sound-specific parameter
                    input.bytes()?; // actor type
                    input.take(2)?; // baby and global flags
                    input.i64()?; // persistent actor ID
                    if input.bool()? {
                        input.vec3()?
                    } else {
                        position
                    }
                } else {
                    block_pos(input)?.map(|v| v as f32 / 8.0)
                };
                let mut sound = Sound {
                    name,
                    position,
                    volume: 1.,
                    pitch: 1.,
                    attached: None,
                };
                if id != 123 {
                    sound.volume = input.f32()?;
                    sound.pitch = input.f32()?;
                    if id == 86 {
                        input.signed()?; // loop count
                    }
                    input.bool()?; // bypass range
                    for length in [8, 4, 4] {
                        if input.bool()? {
                            input.take(length)?;
                        }
                    }
                    if input.bool()? {
                        sound.attached = Some(input.long()?);
                    }
                }
                remember(&mut self.sounds, sound.clone());
                return Ok(Some(Event::Sound(sound)));
            }
            87 => {
                let name = input.string()?;
                let all = input.bool()?;
                input.bool()?; // stop legacy music
                remember(&mut self.stopped_sounds, (!all).then_some(name));
            }
            88 => {
                let action = input.signed()?;
                let text = input.string()?;
                match action {
                    0 => {
                        self.titles.title.clear();
                        self.titles.subtitle.clear();
                    }
                    1 => self.titles = Titles::default(),
                    2 | 6 => {
                        self.titles.title.clone_from(&text);
                        return Ok(Some(Event::Title {
                            text,
                            times: self.titles.times,
                        }));
                    }
                    3 | 7 => self.titles.subtitle = text,
                    4 | 8 => self.titles.actionbar = text,
                    5 => {
                        self.titles.times =
                            Some([input.signed()?, input.signed()?, input.signed()?])
                    }
                    _ => return Ok(None),
                }
            }
            106 => {
                let removed = input.string()?;
                self.scores.remove(&removed);
                if self
                    .sidebar
                    .as_ref()
                    .is_some_and(|s| s.objective == removed)
                {
                    self.sidebar = None;
                }
            }
            107 => {
                if input.bytes()? != b"sidebar" {
                    return Ok(None);
                }
                let objective = input.string()?;
                let title = input.string()?;
                input.bytes()?; // criterion
                let order = input.signed()?;
                self.sidebar = (!objective.is_empty()).then_some(Sidebar {
                    objective,
                    title,
                    order,
                });
            }
            108 => {
                for _ in 0..input.var()? {
                    let kind = input.var()?;
                    input.bytes()?; // action name
                    let row = input.signed_long()?;
                    if kind == 0 {
                        if input.bool()? {
                            if let Some(scores) = self.scores.get_mut(&input.string()?) {
                                scores.remove(&row);
                            }
                        } else {
                            for scores in self.scores.values_mut() {
                                scores.remove(&row);
                            }
                        }
                    } else {
                        let objective = input.string()?;
                        let value = input.i32()?;
                        let (actor, label) = match kind {
                            1 | 2 => (Some(input.signed_long()?), None),
                            3 => (None, Some(input.string()?)),
                            _ => return Err(Error::Invalid("unknown score type")),
                        };
                        self.scores.entry(objective).or_default().insert(
                            row,
                            Score {
                                value,
                                actor,
                                label,
                            },
                        );
                    }
                }
            }
            _ => return Ok(None),
        }
        Ok(Some(Event::Hud))
    }
}
