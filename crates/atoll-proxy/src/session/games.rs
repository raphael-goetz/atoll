//! `/play` lists the open games and takes the player to one. The way in is
//! that of a menu: the waiting room, with its checks and its party rules. A
//! player who reaches a lobby without a way to a game reads the names once.

use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

use atoll_auth::players::play::{OpenGame, OpenGames};
use atoll_routing::{
    Purpose,
    seats::{Claim, Role},
};
use atoll_types::{GroupId, PlayerId};
use atoll_wire::{commands, limbo::Piece, switch::ClientPacket};
use tokio::task::JoinHandle;

use super::{Play, Relay, lobby};
use crate::{Backend, ProxyError, SwitchError, sanctions::games, waiting::Waiting};

const VERB: &str = "play";
/// For a player who types without a pause, in English and German.
pub(super) const TOO_FAST: (&str, &str) = (
    "You are typing commands too fast. Wait a moment and try again.",
    "Du schickst zu schnell Befehle. Warte einen Moment und versuche es noch einmal.",
);
/// Most `/play` commands of one session in [MINUTE]. A visit takes two.
const COMMANDS: usize = 20;
const MINUTE: Duration = Duration::from_secs(60);
/// Games named by `/play`, and by the hint in a lobby.
const LISTED: usize = 10;
const HINTED: usize = 3;
/// Most characters of a name that people chose.
const NAME: usize = 32;
/// How long completions use the same answer, and wait after none came.
const FRESH: Duration = Duration::from_secs(3);
const PAUSE: Duration = Duration::from_secs(30);
/// How long `/play` answers at once that the games cannot be reached. Asking
/// each time would stop the player's own game for as long as that takes.
const REST: Duration = Duration::from_secs(5);
/// Most completions answered in a second. A person types fewer letters.
const TYPED: u32 = 20;
/// When a second click leaves a round. A double click is not one.
const AGAIN: std::ops::Range<Duration> = Duration::from_millis(700)..Duration::from_secs(30);

/// What one session remembers about `/play` and `/lobby`.
#[derive(Default)]
pub(super) struct Desk {
    recent: VecDeque<Instant>,
    /// Names this player has read, by key. Only these may be called closed.
    seen: BTreeMap<String, String>,
    /// The last answer of the control plane.
    known: Option<(Instant, Option<OpenGames>)>,
    /// Completions answered since this moment.
    typed: Option<(Instant, u32)>,
    /// When the player was asked whether to leave this round.
    leave: Option<Instant>,
    greeted: bool,
    /// Waits for the end of the round that the player left.
    watch: Option<JoinHandle<()>>,
}

impl Desk {
    /// Keep the last list in the Bedrock palette when an invitation changes.
    pub(super) fn suggestions(&self) -> Vec<&str> {
        let Some((_, Some(open))) = &self.known else {
            return Vec::new();
        };
        open.games
            .iter()
            .take(LISTED * 2)
            .map(|game| game.key.as_str())
            .collect()
    }

    pub(super) fn allow(&mut self, now: Instant) -> bool {
        self.recent.retain(|at| now.duration_since(*at) < MINUTE);
        let allowed = self.recent.len() < COMMANDS;
        if allowed {
            self.recent.push_back(now);
        }
        allowed
    }

    fn complete(&mut self, now: Instant) -> bool {
        let (since, count) = self.typed.get_or_insert((now, 0));
        if now.duration_since(*since) >= Duration::from_secs(1) {
            (*since, *count) = (now, 0);
        }
        *count += 1;
        *count <= TYPED
    }

    /// Whether the player was asked a moment ago. If not, this is the
    /// question, and the next choice counts.
    pub(super) fn insists(&mut self, now: Instant) -> bool {
        match self.leave {
            Some(at) if now.duration_since(at) < AGAIN.end => {
                let again = AGAIN.contains(&now.duration_since(at));
                if again {
                    self.leave = None;
                }
                again
            }
            _ => {
                self.leave = Some(now);
                false
            }
        }
    }

    fn link(&mut self, game: &OpenGame) -> Piece {
        let name = label(&game.name, &game.key);
        let link = link(&name, &game.key);
        self.seen.insert(game.key.clone(), name);
        link
    }
}

/// Where the player stands.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Place {
    group: Option<GroupId>,
    /// They have a place in a round on this server.
    pub(super) round: bool,
    /// The control plane put that round together and knows when it is over.
    managed: bool,
}

impl Place {
    fn of(backend: &Backend, claim: &Claim) -> Self {
        let managed = claim.placement.is_some();
        Self {
            group: backend.group,
            round: claim.role == Role::Participant && (managed || backend.exclusive),
            managed,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Reply {
    Say(Vec<Piece>),
    /// The round they left has not ended, so no game takes them.
    Busy,
    Join(OpenGame),
}

pub(super) fn say(text: impl Into<String>) -> Piece {
    Piece::Text(text.into())
}

fn link(name: &str, key: &str) -> Piece {
    Piece::Run {
        label: format!("[{name}]"),
        command: format!("/{VERB} {key}"),
    }
}

/// Recognize `/play` and return the rest of the line.
fn parse(command: &str) -> Option<&str> {
    let (verb, rest) = verb(command);
    verb.eq_ignore_ascii_case(VERB).then(|| rest.trim())
}

/// The first word of a command without its slash, and the rest of the line.
pub(super) fn verb(command: &str) -> (&str, &str) {
    let command = command.trim_start().trim_start_matches('/');
    command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""))
}

/// Characters that show nothing, turn the text around or stand for a picture
/// of a resource pack.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
            | '\u{2800}' | '\u{3164}' | '\u{ffa0}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{e000}'..='\u{f8ff}' | '\u{e0000}'..='\u{10ffff}')
}

/// A name that people typed, as plain text of one short line.
fn label(name: &str, key: &str) -> String {
    let mut plain = String::new();
    let mut length = 0;
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            // The client would read the next character as a format.
            chars.next();
            continue;
        }
        let space = c.is_whitespace();
        if (hidden(c) && !space) || (space && (plain.is_empty() || plain.ends_with(' '))) {
            continue;
        }
        if length == NAME {
            break;
        }
        plain.push(if space { ' ' } else { c });
        length += 1;
    }
    let plain = plain.trim_end();
    if plain.is_empty() { key } else { plain }.to_owned()
}

fn playing(count: u32, german: bool) -> String {
    match (count, german) {
        (0, false) => "nobody yet".into(),
        (0, true) => "noch niemand".into(),
        (1, true) => "1 spielt".into(),
        (_, false) => format!("{count} playing"),
        (_, true) => format!("{count} spielen"),
    }
}

/// The link to a game. Games that look the same show their key as well.
fn entry(game: &OpenGame, games: &[&OpenGame], desk: &mut Desk) -> Vec<Piece> {
    let name = label(&game.name, &game.key).to_lowercase();
    let twin = |other: &&&OpenGame| label(&other.name, &other.key).to_lowercase() == name;
    let mut pieces = vec![desk.link(game)];
    if games.iter().filter(twin).count() > 1 {
        pieces.push(say(format!(" {}", game.key)));
    }
    pieces
}

/// One line for each game.
fn list(games: &[&OpenGame], desk: &mut Desk, german: bool) -> Vec<Piece> {
    if games.is_empty() {
        return vec![say(if german {
            "Gerade ist kein Spiel offen."
        } else {
            "No game is open right now."
        })];
    }
    let mut lines = Vec::new();
    for game in games.iter().take(LISTED) {
        if !lines.is_empty() {
            lines.push(say("\n"));
        }
        lines.extend(entry(game, games, desk));
        lines.push(say(format!("  {}", playing(game.playing, german))));
    }
    if games.len() > LISTED {
        lines.push(say(if german {
            "\nSchreibe /play und einen Namen für weitere"
        } else {
            "\nType /play and a name for more"
        }));
    }
    lines
}

/// What the player gets for `/play` with this text.
fn answer(
    open: &OpenGames,
    asked: &str,
    place: Place,
    desk: &mut Desk,
    now: Instant,
    german: bool,
) -> Reply {
    let all: Vec<_> = open.games.iter().collect();
    if asked.is_empty() {
        return Reply::Say(list(&all, desk, german));
    }
    let wanted = asked.to_lowercase();
    let named = |key: &str, name: &str| {
        name.to_lowercase() == wanted || label(name, key).to_lowercase() == wanted
    };
    let found = match all.iter().find(|game| game.key.to_lowercase() == wanted) {
        Some(game) => vec![*game],
        None => all
            .iter()
            .copied()
            .filter(|game| named(&game.key, &game.name))
            .collect(),
    };
    let game = match found[..] {
        [game] => game,
        [] => return Reply::Say(missing(open, &wanted, asked, desk, german)),
        _ => {
            let mut lines = vec![say(if german {
                "Mehrere Spiele heißen so. Wähle eines:\n"
            } else {
                "Several games have this name. Choose one:\n"
            })];
            lines.extend(list(&found, desk, german));
            return Reply::Say(lines);
        }
    };
    let name = label(&game.name, &game.key);
    desk.seen.insert(game.key.clone(), name.clone());
    if place.group == Some(game.group) {
        return Reply::Say(vec![say(if german {
            format!("Du bist schon in {name}.")
        } else {
            format!("You are already in {name}.")
        })]);
    }
    let over = place.managed && open.busy == Some(false);
    if place.round && !over {
        // The link runs `/lobby`, which then need not ask again.
        desk.leave = Some(now);
        return Reply::Say(lobby::question(german));
    }
    if open.busy == Some(true) {
        return Reply::Busy;
    }
    Reply::Join(game.clone())
}

/// A game that this player saw may be called closed. Any other name is only
/// repeated, so that nobody learns of a game that is not open to them.
fn missing(
    open: &OpenGames,
    wanted: &str,
    asked: &str,
    desk: &mut Desk,
    german: bool,
) -> Vec<Piece> {
    let seen = desk
        .seen
        .iter()
        .find(|(key, name)| key.to_lowercase() == wanted || name.to_lowercase() == wanted);
    if let Some((key, name)) = seen {
        let barred = open.barred.iter().any(|(other, _)| other == key);
        return vec![say(match (barred, german) {
            (true, false) => format!("You cannot join {name} at the moment."),
            (true, true) => format!("Du kannst {name} gerade nicht beitreten."),
            (false, false) => format!("{name} is closed right now."),
            (false, true) => format!("{name} ist gerade geschlossen."),
        })];
    }
    let asked = label(asked, "?");
    let mut lines = vec![say(if german {
        format!("Es gibt kein offenes Spiel namens {asked}.\n")
    } else {
        format!("There is no open game called {asked}.\n")
    })];
    let all: Vec<_> = open.games.iter().collect();
    lines.extend(list(&all, desk, german));
    lines
}

/// The line for a player who reached a lobby.
fn hint(open: &OpenGames, desk: &mut Desk, german: bool) -> Vec<Piece> {
    let title = match (open.games.len(), german) {
        (0, _) => return Vec::new(),
        (1, false) => "Open now:",
        (1, true) => "Jetzt offen:",
        (_, false) => "Open games:",
        (_, true) => "Offene Spiele:",
    };
    let mut line = vec![say(title)];
    let all: Vec<_> = open.games.iter().collect();
    for game in all.iter().take(HINTED) {
        line.push(say(" "));
        line.extend(entry(game, &all, desk));
    }
    if let more @ 1.. = open.games.len().saturating_sub(HINTED) {
        line.push(say(if german {
            format!(" und {more} weitere, ")
        } else {
            format!(" and {more} more, ")
        }));
        line.push(Piece::Run {
            label: format!("/{VERB}"),
            command: format!("/{VERB}"),
        });
    }
    line
}

/// Where the game's name starts in a line that a client wants completed.
fn completes(line: &str) -> Option<usize> {
    let (verb, rest) = line.split_once(' ')?;
    verb.strip_prefix('/')
        .unwrap_or(verb)
        .eq_ignore_ascii_case(VERB)
        .then_some(line.len() - rest.len())
}

/// Keys of the open games whose key or name starts like this.
fn offers(open: &OpenGames, start: &str) -> Vec<(String, String)> {
    let start = start.trim_start().to_lowercase();
    open.games
        .iter()
        .map(|game| (game.key.clone(), label(&game.name, &game.key)))
        .filter(|(key, name)| {
            key.to_lowercase().starts_with(&start) || name.to_lowercase().starts_with(&start)
        })
        .take(LISTED * 2)
        .collect()
}

impl Play<'_> {
    /// The games that this player's address could also reach. A routing rule
    /// can close an address to them while its room is open.
    fn reachable(&self, mut open: OpenGames) -> OpenGames {
        let policy = self.proxy.directory.snapshot().policy.clone();
        open.games.retain(|game| {
            let mut route = self
                .proxy
                .route_request(self.id, &game.host, Purpose::QuickJoin);
            route.group = Some(game.group.to_string());
            if let Some(round) = game.round {
                route.purpose = Purpose::PartyMove;
                route.party_size = round;
            }
            policy.leads_to_group(&route)
        });
        open
    }

    pub(super) fn place(&self) -> Place {
        self.target
            .server
            .as_ref()
            .map_or_else(Place::default, |server| {
                let assignment = &server.assignment;
                Place::of(&assignment.backend, &assignment.seat.claim)
            })
    }

    /// The server's command tree with the proxy's own commands in it.
    pub(super) fn with_commands(&self, packet: &[u8]) -> Option<Vec<u8>> {
        if !self.proxy.answers_players() {
            return None;
        }
        // The tree is not worth a connection.
        let tree = commands::with_command(packet, lobby::VERB, None).ok()??;
        commands::with_command(&tree, VERB, Some("game")).ok()?
    }

    /// Consume `/play` with its completions, `/lobby` and `/hub`. A signed
    /// command counts only where the listener owns the chat history, as for
    /// its others.
    pub(super) async fn player_command(
        &mut self,
        kind: ClientPacket<'_>,
        owned: bool,
        mode: Relay,
        packet: &[u8],
    ) -> Result<bool, ProxyError> {
        if mode != Relay::Playing || !self.proxy.answers_players() {
            return Ok(false);
        }
        let command = match kind {
            ClientPacket::Command(command) => command,
            ClientPacket::ChatCommand(command) if owned => command,
            ClientPacket::Other => return self.complete(packet).await,
            _ => return Ok(false),
        };
        let reply = if let Some(asked) = parse(command) {
            self.play(asked).await
        } else if lobby::asked(command) {
            self.lobby()
        } else {
            return Ok(false);
        };
        if !reply.is_empty() {
            self.client.link.line(&reply).await?;
        }
        Ok(true)
    }

    /// Ask the control plane for the games, unless it just failed to answer.
    async fn open_games(&mut self, rest: Duration) -> Option<&OpenGames> {
        let resting = matches!(&self.games.known, Some((at, None)) if at.elapsed() < rest);
        if !resting {
            let open = self.target.gate.games().await;
            let open = open.map(|open| self.reachable(open));
            self.games.known = Some((Instant::now(), open));
        }
        self.games.known.as_ref()?.1.as_ref()
    }

    async fn play(&mut self, asked: &str) -> Vec<Piece> {
        let german = self.german();
        let now = Instant::now();
        let text = |english: &str, other: &str| vec![say(if german { other } else { english })];
        if !self.games.allow(now) {
            return text(TOO_FAST.0, TOO_FAST.1);
        }
        if self.target.server.is_none() {
            return if self.waiting.as_ref().is_some_and(Waiting::menu) {
                text(
                    "You are waiting for a game. Type /cancel to go back to a lobby first.",
                    "Du wartest auf ein Spiel. Schreibe erst /cancel, um in eine Lobby zurückzukehren.",
                )
            } else if self.waiting.as_ref().is_some_and(Waiting::addressed) {
                text(
                    "You are waiting for players at this game's own address. Join the network's address to choose another game.",
                    "Du wartest an der eigenen Adresse dieses Spiels auf Spieler. Verbinde dich mit der Adresse des Netzwerks, um ein anderes Spiel zu wählen.",
                )
            } else {
                text(
                    "You are waiting for a place. You can use /play once you are in.",
                    "Du wartest auf einen Platz. Danach kannst du /play benutzen.",
                )
            };
        }
        let Some(open) = self.open_games(REST).await.cloned() else {
            return text(
                "The games cannot be reached right now. Try again later.",
                "Die Spiele sind gerade nicht erreichbar. Versuche es später noch einmal.",
            );
        };
        let place = self.place();
        match answer(&open, asked, place, &mut self.games, now, german) {
            Reply::Say(lines) => lines,
            Reply::Busy => {
                self.watch_round();
                text(
                    "Your last round is still running. You can join another game when it has ended.",
                    "Deine letzte Runde läuft noch. Sobald sie vorbei ist, kannst du ein anderes Spiel betreten.",
                )
            }
            Reply::Join(game) => self.enter_game(&game, german),
        }
    }

    /// Name the open games once the round that the player left has ended.
    fn watch_round(&mut self) {
        let watched = self.games.watch.as_ref().is_some_and(|w| !w.is_finished());
        if !watched
            && self.in_lobby()
            && let Some(edge) = &self.proxy.sanctions
            && let Some(epoch) = self.target.gate.epoch()
        {
            let task = games::after_round(edge, self.proxy.switches(), PlayerId(self.id), epoch);
            self.games.watch = Some(task);
        }
    }

    /// Take the way of a menu. The waiting room tells the player the rest.
    fn enter_game(&self, game: &OpenGame, german: bool) -> Vec<Piece> {
        let switches = self.proxy.switches();
        let name = label(&game.name, &game.key);
        let id = self.id;
        match switches.enter_room(id, game.group) {
            Ok(result) => {
                // This relay carries the move out, so another task waits.
                tokio::spawn(async move {
                    // Whoever left has read there why no game takes them.
                    if let Ok(Err(error)) = result.await
                        && switches.settled(id)
                        && let Some(text) = refused(error, &name, german)
                    {
                        switches.tell(id, text);
                    }
                });
                Vec::new()
            }
            Err(SwitchError::Busy) => vec![say(lobby::on_the_way(german))],
            Err(error) => refused(error, &name, german).map(say).into_iter().collect(),
        }
    }

    async fn complete(&mut self, packet: &[u8]) -> Result<bool, ProxyError> {
        let Some(request) = commands::completion(packet)? else {
            return Ok(false);
        };
        let Some(start) = completes(request.line) else {
            return Ok(false);
        };
        let now = Instant::now();
        if !self.games.complete(now) {
            return Ok(true);
        }
        // A client asks again for every letter.
        let fresh = matches!(&self.games.known, Some((at, Some(_))) if at.elapsed() < FRESH);
        if !fresh {
            self.open_games(PAUSE).await;
        }
        let Some((_, Some(open))) = &self.games.known else {
            return Ok(true);
        };
        let offers = offers(open, &request.line[start..]);
        let pairs: Vec<_> = offers
            .iter()
            .map(|(key, name)| (key.as_str(), name.as_str()))
            .collect();
        let answer = request.answer(start, &pairs)?;
        self.games.seen.extend(offers);
        self.client.link.send(answer).await?;
        Ok(true)
    }

    pub(super) fn in_lobby(&self) -> bool {
        self.target
            .server
            .as_ref()
            .is_some_and(|server| server.assignment.backend.lobby)
    }

    /// Runs after every arrival. In a lobby, ask whether to name the games,
    /// until the session has named some.
    pub(super) fn greet(&mut self) {
        // Every round asks for itself before the player leaves it.
        self.games.leave = None;
        if !self.games.greeted
            && self.in_lobby()
            && self.proxy.answers_players()
            && let Some(edge) = &self.proxy.sanctions
            && let Some(epoch) = self.target.gate.epoch()
        {
            self.games.greeted = true;
            games::arrived(edge, self.proxy.switches(), PlayerId(self.id), epoch);
        }
    }

    pub(super) async fn name_games(&mut self, open: OpenGames) -> Result<(), ProxyError> {
        let open = self.reachable(open);
        // The player can have gone on while the answer was on its way. Then,
        // and without a game to join, the next lobby asks again.
        if !self.in_lobby() || open.games.is_empty() || open.busy == Some(true) {
            self.games.greeted = false;
            return Ok(());
        }
        self.games.greeted = true;
        let german = self.german();
        let line = hint(&open, &mut self.games, german);
        if matches!(self.client.link, crate::transport::Peer::Bedrock(_)) {
            self.games.known = Some((Instant::now(), Some(open)));
            self.command_palette().await?;
        }
        self.client.link.line(&line).await
    }
}

/// What to say about a move that did not start.
fn refused(error: SwitchError, name: &str, german: bool) -> Option<String> {
    Some(match (error, german) {
        // The player has read the decision itself, or has moved on.
        (SwitchError::Denied | SwitchError::Stale | SwitchError::Offline, _) => return None,
        (SwitchError::Full, false) => format!("{name} is full right now."),
        (SwitchError::Full, true) => format!("{name} ist gerade voll."),
        (_, false) => format!("You could not join {name}. Try again."),
        (_, true) => format!("Du konntest {name} nicht beitreten. Versuche es noch einmal."),
    })
}

#[cfg(test)]
mod tests {
    use atoll_routing::seats::{MatchPlacement, Member, ReservationId};
    use atoll_types::{Timestamp, players::SessionEpoch};

    use super::*;

    fn game(key: &str, name: &str, playing: u32) -> OpenGame {
        OpenGame {
            key: key.into(),
            name: name.into(),
            group: GroupId::generate(),
            host: format!("play-{key}.localhost"),
            round: None,
            playing,
        }
    }

    fn open(games: Vec<OpenGame>) -> OpenGames {
        OpenGames {
            games,
            ..OpenGames::default()
        }
    }

    fn text(pieces: &[Piece]) -> String {
        pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => text.as_str(),
                Piece::Run { label, .. } => label,
            })
            .collect()
    }

    fn clicks(pieces: &[Piece]) -> Vec<&str> {
        pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Text(_) => None,
                Piece::Run { command, .. } => Some(command.as_str()),
            })
            .collect()
    }

    /// The answer of a player in a lobby.
    fn ask(open: &OpenGames, asked: &str, desk: &mut Desk, german: bool) -> Reply {
        answer(open, asked, Place::default(), desk, Instant::now(), german)
    }

    fn said(reply: Reply) -> Vec<Piece> {
        match reply {
            Reply::Say(pieces) => pieces,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_command_is_recognized_with_and_without_a_name() {
        assert_eq!(parse("play"), Some(""));
        assert_eq!(parse("/Play  Sky Steps "), Some("Sky Steps"));
        assert_eq!(parse("players"), None);
        assert_eq!(parse("server play"), None);
    }

    #[test]
    fn the_list_names_each_open_game_with_its_players() {
        let games = open(vec![
            game("ghost-house", "Ghost House", 3),
            game("hill", "Hill", 1),
            game("sky-steps", "Sky Steps", 0),
        ]);
        let mut desk = Desk::default();
        let lines = said(ask(&games, "", &mut desk, false));
        assert_eq!(
            text(&lines),
            "[Ghost House]  3 playing\n[Hill]  1 playing\n[Sky Steps]  nobody yet"
        );
        assert_eq!(
            clicks(&lines),
            ["/play ghost-house", "/play hill", "/play sky-steps"]
        );
        let lines = said(ask(&games, "", &mut desk, true));
        assert_eq!(
            text(&lines),
            "[Ghost House]  3 spielen\n[Hill]  1 spielt\n[Sky Steps]  noch niemand"
        );
        let none = said(ask(&open(vec![]), "", &mut desk, false));
        assert_eq!(text(&none), "No game is open right now.");
    }

    #[test]
    fn a_long_list_ends_after_ten_games() {
        let games = (0..11).map(|i| game(&format!("g{i}"), &format!("Game {i}"), 0));
        let games = open(games.collect());
        let lines = said(ask(&games, "", &mut Desk::default(), false));
        assert_eq!(clicks(&lines).len(), 10);
        let text = text(&lines);
        assert_eq!(text.lines().count(), 11);
        assert!(text.ends_with("\nType /play and a name for more"));
        assert!(!text.contains("Game 10"));
    }

    #[test]
    fn a_game_is_found_by_its_key_or_its_only_name() {
        let games = open(vec![
            game("hill", "The §lHill", 0),
            game("one", "Twin", 0),
            game("two", "twin", 0),
            game("twin-tower", "one", 0),
        ]);
        let mut desk = Desk::default();
        for asked in ["hill", "HILL", "the hill", "the §lhill"] {
            let reply = ask(&games, asked, &mut desk, false);
            assert_eq!(reply, Reply::Join(games.games[0].clone()), "{asked}");
        }
        // A key comes before a name.
        let reply = ask(&games, "one", &mut desk, false);
        assert_eq!(reply, Reply::Join(games.games[1].clone()));
        let lines = said(ask(&games, "Twin", &mut desk, false));
        assert_eq!(
            text(&lines),
            "Several games have this name. Choose one:\n[Twin] one  nobody yet\n[twin] two  nobody yet"
        );
        assert_eq!(clicks(&lines), ["/play one", "/play two"]);
    }

    #[test]
    fn a_closed_game_is_named_only_to_players_who_saw_it() {
        let games = open(vec![game("sky-steps", "Sky Steps", 0)]);
        let rest = open(vec![game("hill", "Hill", 0)]);
        let mut desk = Desk::default();
        let unknown = said(ask(&rest, "sky-steps", &mut desk, false));
        assert_eq!(
            text(&unknown),
            "There is no open game called sky-steps.\n[Hill]  nobody yet"
        );
        ask(&games, "", &mut desk, false);
        for asked in ["sky-steps", "sky steps"] {
            let closed = said(ask(&rest, asked, &mut desk, false));
            assert_eq!(text(&closed), "Sky Steps is closed right now.");
        }
        let closed = said(ask(&rest, "sky-steps", &mut desk, true));
        assert_eq!(text(&closed), "Sky Steps ist gerade geschlossen.");
    }

    #[test]
    fn a_ban_between_the_list_and_the_click_stops_the_player() {
        let games = open(vec![game("hill", "Hill", 0)]);
        let banned = OpenGames {
            barred: vec![("hill".into(), "Hill".into())],
            ..OpenGames::default()
        };
        let mut desk = Desk::default();
        // Who never saw the game does not learn that it exists.
        let unknown = said(ask(&banned, "hill", &mut desk, false));
        assert!(text(&unknown).starts_with("There is no open game called hill."));
        ask(&games, "", &mut desk, false);
        let barred = said(ask(&banned, "hill", &mut desk, false));
        assert_eq!(text(&barred), "You cannot join Hill at the moment.");
        assert!(clicks(&barred).is_empty());
        assert!(offers(&banned, "").is_empty());
        assert!(hint(&banned, &mut desk, false).is_empty());
    }

    #[test]
    fn names_that_people_chose_stay_plain_and_short() {
        for (name, plain) in [
            ("§k§lSky§r  Steps", "Sky Steps"),
            ("A\u{202e}\u{200b}B\n\tC", "AB C"),
            ("Trailing §", "Trailing"),
            ("\u{e001}§a", "key"),
            ("\u{3164}\u{2800}\u{115f}", "key"),
            ("Türme & Drachen 🐉", "Türme & Drachen 🐉"),
        ] {
            assert_eq!(label(name, "key"), plain);
        }
        assert_eq!(label(&"ab ".repeat(40), "key").chars().count(), NAME);
        // Text in a name is never a click.
        let games = open(vec![game("x", "/op me §n[Free]", 0)]);
        let lines = said(ask(&games, "", &mut Desk::default(), false));
        assert_eq!(text(&lines), "[/op me [Free]]  nobody yet");
        assert_eq!(clicks(&lines), ["/play x"]);
        let echo = said(ask(&games, "§cno\u{202e}ne", &mut Desk::default(), false));
        assert!(text(&echo).starts_with("There is no open game called none.\n"));
    }

    #[test]
    fn a_round_says_what_leaving_costs_and_links_to_the_lobby() {
        let mut games = open(vec![game("hill", "Hill", 1), game("sky", "Sky", 0)]);
        let place = Place {
            group: Some(games.games[0].group),
            round: true,
            managed: true,
        };
        let mut desk = Desk::default();
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let reply = answer(&games, "hill", place, &mut desk, start, false);
        assert_eq!(text(&said(reply)), "You are already in Hill.");
        // An earlier control plane does not say whether the round still runs.
        for busy in [None, Some(true)] {
            games.busy = busy;
            let lines = said(answer(&games, "sky", place, &mut desk, start, false));
            assert_eq!(
                text(&lines),
                "You are in a round. If you leave, it is over for you, and you can join another game when it has ended. [Leave the round]"
            );
            assert_eq!(clicks(&lines), ["/lobby"]);
        }
        // The question was asked, so the click on the link counts. A double
        // click does not.
        assert!(!desk.insists(after(200)));
        assert!(desk.insists(after(1_000)));
        // `/lobby` alone asks first, and a click much later asks again.
        assert!(!desk.insists(after(2_000)));
        assert!(!desk.insists(after(60_000)));
        assert!(desk.insists(after(62_000)));
        // The result is on the screen, and nothing is left to lose.
        games.busy = Some(false);
        let reply = answer(&games, "sky", place, &mut desk, start, false);
        assert_eq!(reply, Reply::Join(games.games[1].clone()));
        // Nobody tells the control plane about a round of a server's own.
        let own = Place {
            managed: false,
            ..place
        };
        let reply = answer(&games, "sky", own, &mut desk, start, false);
        assert_eq!(clicks(&said(reply)), ["/lobby"]);
    }

    #[test]
    fn a_round_that_still_runs_moves_nobody() {
        let games = OpenGames {
            busy: Some(true),
            ..open(vec![game("sky", "Sky", 0)])
        };
        let mut desk = Desk::default();
        assert_eq!(ask(&games, "sky", &mut desk, false), Reply::Busy);
        // Looking is free.
        assert!(text(&said(ask(&games, "", &mut desk, false))).starts_with("[Sky]"));
    }

    #[test]
    fn only_a_place_in_a_round_counts_as_one() {
        let endpoint = (std::net::Ipv4Addr::LOCALHOST, 25566).into();
        let lobby = Backend::ready("lobby", 1, endpoint, 5);
        let own = Backend {
            exclusive: true,
            ..lobby.clone()
        };
        let mut claim = Claim {
            placement: None,
            reservation: ReservationId::generate(),
            target: lobby.candidate().target(),
            member: Member {
                player: PlayerId(uuid::Uuid::nil()),
                epoch: SessionEpoch::generate(),
                reference: None,
            },
            role: Role::Participant,
            expires_at: Timestamp::now(),
        };
        assert_eq!(Place::of(&lobby, &claim), Place::default());
        let place = Place::of(&own, &claim);
        assert!(place.round && !place.managed);
        claim.placement = Some(MatchPlacement {
            lease: ReservationId::generate(),
            slot: Some(1),
            resets: 0,
            revision: 1,
            team: 1,
            friendly_fire: false,
        });
        let place = Place::of(&lobby, &claim);
        assert!(place.round && place.managed);
        claim.role = Role::Spectator;
        assert!(!Place::of(&own, &claim).round);
    }

    #[test]
    fn completions_are_answered_at_the_speed_of_a_person() {
        let mut desk = Desk::default();
        let start = Instant::now();
        for _ in 0..TYPED {
            assert!(desk.complete(start));
        }
        assert!(!desk.complete(start + Duration::from_millis(999)));
        assert!(desk.complete(start + Duration::from_secs(1)));
    }

    #[test]
    fn a_session_is_limited() {
        let mut desk = Desk::default();
        let start = Instant::now();
        for _ in 0..COMMANDS {
            assert!(desk.allow(start));
        }
        assert!(!desk.allow(start + Duration::from_secs(59)));
        assert!(desk.allow(start + MINUTE));
    }

    #[test]
    fn completions_offer_the_keys_of_open_games() {
        assert_eq!(completes("/play "), Some(6));
        assert_eq!(completes("/PLAY sk"), Some(6));
        assert_eq!(completes("/play"), None);
        assert_eq!(completes("/players x"), None);
        let games = open(vec![
            game("sky-steps", "§lSky Steps", 0),
            game("hill", "King", 0),
        ]);
        let keys = |start| -> Vec<_> {
            let offers = offers(&games, start);
            offers.into_iter().map(|(key, _)| key).collect()
        };
        assert_eq!(keys(""), ["sky-steps", "hill"]);
        assert_eq!(keys("Sky s"), ["sky-steps"]);
        assert_eq!(keys("ki"), ["hill"]);
        assert!(keys("ghost").is_empty());
        assert_eq!(offers(&games, "s")[0].1, "Sky Steps");
    }

    #[test]
    fn the_hint_names_at_most_three_games() {
        let mut games = open(vec![]);
        let mut desk = Desk::default();
        assert!(hint(&games, &mut desk, false).is_empty());
        games.games.push(game("a", "A", 0));
        assert_eq!(text(&hint(&games, &mut desk, false)), "Open now: [A]");
        assert_eq!(text(&hint(&games, &mut desk, true)), "Jetzt offen: [A]");
        games.games.push(game("b", "B", 0));
        assert_eq!(text(&hint(&games, &mut desk, false)), "Open games: [A] [B]");
        for key in ["c", "d", "e"] {
            games.games.push(game(key, key, 0));
        }
        let line = hint(&games, &mut desk, false);
        assert_eq!(text(&line), "Open games: [A] [B] [c] and 2 more, /play");
        assert_eq!(clicks(&line), ["/play a", "/play b", "/play c", "/play"]);
        assert_eq!(
            text(&hint(&games, &mut desk, true)),
            "Offene Spiele: [A] [B] [c] und 2 weitere, /play"
        );
        // Two games of one name are told apart, as in the list.
        let twins = open(vec![game("one", "Hill", 0), game("two", "hill", 0)]);
        assert_eq!(
            text(&hint(&twins, &mut desk, false)),
            "Open games: [Hill] one [hill] two"
        );
        // Named once, a game may be called closed later.
        let closed = said(ask(&open(vec![]), "a", &mut desk, false));
        assert_eq!(text(&closed), "A is closed right now.");
    }
}
