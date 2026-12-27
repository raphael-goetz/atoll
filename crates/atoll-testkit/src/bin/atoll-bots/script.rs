//! The command file: one line per action, read as it grows.

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    time::Duration,
};

use atoll_testkit::ChatMode;
use atoll_wire::menus::ClickMode;

/// Bytes read from the file at once.
const CHUNK: u64 = 1 << 20;

/// Farthest walk of one line in blocks.
const MAX_WALK: f64 = 256.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    Sneak,
    Walk,
    Run,
}

fn pace(word: Option<&str>) -> Result<Pace, String> {
    match word {
        Some("sneak") => Ok(Pace::Sneak),
        None | Some("walk") => Ok(Pace::Walk),
        Some("run") => Ok(Pace::Run),
        _ => Err("choose sneak, walk or run".into()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    Say(String),
    Command(String),
    ChatMode(ChatMode),
    Look(f32, f32),
    Face([i32; 3]),
    Walk(f64, f64),
    Go([i32; 3], Pace),
    Wander(Pace),
    Jump,
    Click(i16, i8, ClickMode),
    Close,
    Hotbar(i16),
    Use,
    UseOn([i32; 3]),
    Sneak(bool),
    Attack(i32),
    Interact(i32),
    Answer(usize),
    Respawn,
    Leave,
    Join,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Line {
    /// An action of one bot, or of all without a name.
    Bot(Option<String>, Action),
    Wait(Duration),
    Quit,
}

fn number<T: std::str::FromStr>(text: Option<&str>, what: &str) -> Result<T, String> {
    let text = text.ok_or_else(|| format!("{what} is missing"))?;
    text.parse().map_err(|_| format!("{what} is not a number"))
}

fn finite(text: Option<&str>, what: &str) -> Result<f64, String> {
    let value: f64 = number(text, what)?;
    value
        .is_finite()
        .then_some(value)
        .ok_or_else(|| format!("{what} is not finite"))
}

fn block(words: &mut std::str::SplitWhitespace<'_>) -> Result<[i32; 3], String> {
    let mut at = [0; 3];
    for (axis, name) in at.iter_mut().zip(["x", "y", "z"]) {
        *axis = number(words.next(), name)?;
    }
    Ok(at)
}

/// Read a chat visibility, for the option and the command.
pub(crate) fn chat_mode(text: &str) -> Option<ChatMode> {
    match text {
        "enabled" => Some(ChatMode::Enabled),
        "commands" => Some(ChatMode::Commands),
        "hidden" => Some(ChatMode::Hidden),
        _ => None,
    }
}

/// Read one line. Blank lines and lines that start with `#` give none.
pub(crate) fn parse(line: &str) -> Result<Option<Line>, String> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim_start();
    match first {
        "quit" if rest.is_empty() => return Ok(Some(Line::Quit)),
        "wait" => {
            let seconds = finite(Some(rest), "the time")?;
            return Duration::try_from_secs_f64(seconds)
                .map(|time| Some(Line::Wait(time)))
                .map_err(|_| "the time is out of range".into());
        }
        _ => {}
    }
    let (verb, text) = rest.split_once(' ').unwrap_or((rest, ""));
    let text = text.trim_start();
    let mut words = text.split_whitespace();
    let mut extra = 0;
    let action = match verb {
        "say" | "command" if text.is_empty() => return Err(format!("{verb} needs a text")),
        "say" => Action::Say(text.into()),
        "command" => Action::Command(text.into()),
        _ => {
            let action = match verb {
                "chat-mode" => Action::ChatMode(
                    words
                        .next()
                        .and_then(chat_mode)
                        .ok_or("chat-mode takes enabled, commands or hidden")?,
                ),
                "look" => {
                    let yaw = finite(words.next(), "yaw")? as f32;
                    let pitch = finite(words.next(), "pitch")? as f32;
                    if !(-90.0..=90.0).contains(&pitch) {
                        return Err("pitch must be from -90 to 90".into());
                    }
                    Action::Look(yaw, pitch)
                }
                "walk" => {
                    let (dx, dz) = (finite(words.next(), "dx")?, finite(words.next(), "dz")?);
                    if dx.hypot(dz) > MAX_WALK {
                        return Err(format!("walk at most {MAX_WALK} blocks"));
                    }
                    Action::Walk(dx, dz)
                }
                "click" => {
                    let slot: i16 = number(words.next(), "the slot")?;
                    let (button, mode) = match words.next() {
                        None | Some("left") => (0, ClickMode::Pickup),
                        Some("right") => (1, ClickMode::Pickup),
                        Some("shift") => (0, ClickMode::QuickMove),
                        Some(_) => return Err("click with left, right or shift".into()),
                    };
                    Action::Click(slot, button, mode)
                }
                "hotbar" => {
                    let slot: i16 = number(words.next(), "the slot")?;
                    if !(0..9).contains(&slot) {
                        return Err("the slot must be from 0 to 8".into());
                    }
                    Action::Hotbar(slot)
                }
                "attack" => Action::Attack(number(words.next(), "the entity ID")?),
                "interact" => Action::Interact(number(words.next(), "the entity ID")?),
                "answer" => Action::Answer(number(words.next(), "the button")?),
                "jump" => Action::Jump,
                "close" => Action::Close,
                "use" => Action::Use,
                "use-on" => Action::UseOn(block(&mut words)?),
                "face" => Action::Face(block(&mut words)?),
                "go" => Action::Go(block(&mut words)?, pace(words.next())?),
                "wander" => Action::Wander(pace(words.next())?),
                "sneak" => Action::Sneak(match words.next() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err("sneak takes on or off".into()),
                }),
                "respawn" => Action::Respawn,
                "leave" => Action::Leave,
                "join" => Action::Join,
                "" => return Err("an action is missing".into()),
                _ => return Err("unknown action".into()),
            };
            extra = words.count();
            action
        }
    };
    if extra > 0 {
        return Err("too many words".into());
    }
    Ok(Some(Line::Bot(
        (first != "all").then(|| first.to_owned()),
        action,
    )))
}

/// Follows a file and hands out its complete lines in order.
pub(crate) struct Tail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    lines: VecDeque<String>,
}

impl Tail {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            partial: Vec::new(),
            lines: VecDeque::new(),
        }
    }

    /// The next complete line. A missing file has none yet. A file that got
    /// shorter was written anew and is read from its start.
    pub(crate) fn line(&mut self) -> io::Result<Option<String>> {
        if self.lines.is_empty() {
            self.read()?;
        }
        Ok(self.lines.pop_front())
    }

    fn read(&mut self) -> io::Result<()> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if file.metadata()?.len() < self.offset {
            self.offset = 0;
            self.partial.clear();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        self.offset += file.take(CHUNK).read_to_end(&mut self.partial)? as u64;
        while let Some(end) = self.partial.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=end).collect();
            self.lines
                .push_back(String::from_utf8_lossy(&line).trim_end().to_owned());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn bot(name: &str, action: Action) -> Result<Option<Line>, String> {
        Ok(Some(Line::Bot(Some(name.into()), action)))
    }

    #[test]
    fn lines_name_a_bot_and_an_action() {
        assert_eq!(parse("  "), Ok(None));
        assert_eq!(parse("# note"), Ok(None));
        assert_eq!(parse("quit"), Ok(Some(Line::Quit)));
        assert_eq!(
            parse("wait 1.5"),
            Ok(Some(Line::Wait(Duration::from_millis(1500))))
        );
        assert_eq!(
            parse("all say hello  there"),
            Ok(Some(Line::Bot(None, Action::Say("hello  there".into()))))
        );
        assert_eq!(
            parse("A command link 12"),
            bot("A", Action::Command("link 12".into()))
        );
        assert_eq!(parse("A walk 2 -1.5"), bot("A", Action::Walk(2.0, -1.5)));
        assert_eq!(parse("A face -3 65 4"), bot("A", Action::Face([-3, 65, 4])));
        assert_eq!(
            parse("A go -3 65 4"),
            bot("A", Action::Go([-3, 65, 4], Pace::Walk))
        );
        assert_eq!(
            parse("all go 1 2 3 run"),
            Ok(Some(Line::Bot(None, Action::Go([1, 2, 3], Pace::Run))))
        );
        assert_eq!(parse("A wander"), bot("A", Action::Wander(Pace::Walk)));
        assert_eq!(
            parse("all wander sneak"),
            Ok(Some(Line::Bot(None, Action::Wander(Pace::Sneak))))
        );
        assert_eq!(
            parse("A click 4 shift"),
            bot("A", Action::Click(4, 0, ClickMode::QuickMove))
        );
        assert_eq!(parse("A interact 12"), bot("A", Action::Interact(12)));
        assert_eq!(parse("A answer 1"), bot("A", Action::Answer(1)));
        assert_eq!(
            parse("A chat-mode commands"),
            bot("A", Action::ChatMode(ChatMode::Commands))
        );
        assert_eq!(parse("A hotbar 8"), bot("A", Action::Hotbar(8)));
        assert_eq!(
            parse("A use-on 3 63 -2"),
            bot("A", Action::UseOn([3, 63, -2]))
        );
        assert_eq!(parse("A sneak on"), bot("A", Action::Sneak(true)));
        assert_eq!(parse("A sneak off"), bot("A", Action::Sneak(false)));
    }

    #[test]
    fn unreadable_lines_are_refused() {
        for line in [
            "A",
            "A dance",
            "A say",
            "A look 1",
            "A look 0 91",
            "A face 0 64",
            "A face 0 64.5 0",
            "A go 0 64",
            "A go 0 64 1 fast",
            "A go 0 64 1 run twice",
            "A wander on",
            "A wander walk run",
            "A walk NaN 1",
            "A walk 300 0",
            "A click x",
            "A click 1 middle",
            "A hotbar 9",
            "A chat-mode",
            "A chat-mode off",
            "A jump twice",
            "A use-on 3 63",
            "A use-on 3 63.5 0",
            "A sneak",
            "A sneak maybe",
            "wait",
            "wait -1",
            "quit now",
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn a_line_counts_once_it_is_complete() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("commands");
        let mut tail = Tail::new(path.clone());
        assert_eq!(tail.line()?, None);
        let mut file = File::create(&path)?;
        file.write_all(b"one\ntw")?;
        assert_eq!(tail.line()?.as_deref(), Some("one"));
        assert_eq!(tail.line()?, None);
        file.write_all(b"o\n")?;
        assert_eq!(tail.line()?.as_deref(), Some("two"));
        std::fs::write(&path, "new\n")?;
        assert_eq!(tail.line()?.as_deref(), Some("new"));
        Ok(())
    }
}
