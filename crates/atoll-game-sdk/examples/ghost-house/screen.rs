//! Public phase changes, private controls and a short result for each side.

use super::{Phase, Round, SECOND, Seat, abilities, check};
use atoll_game_sdk::{Bar, BarColor, Ctx, PlayerId, TitleCard};

fn title(ctx: &Ctx, id: Option<PlayerId>, text: &str, subtitle: &str) {
    check(
        ctx,
        ctx.title(
            id,
            Some(TitleCard {
                text: text.into(),
                subtitle: subtitle.into(),
                fade_in: 3,
                stay: 60,
                fade_out: 9,
            }),
        ),
    );
}

pub(super) fn role(ctx: &Ctx, s: &Seat, turn: u64) {
    if s.ghost {
        check(
            ctx,
            ctx.send(
                s.id,
                "You are a ghost. When the doors slam, hunt with the sickle in slot 1.",
            ),
        );
    } else {
        let seconds = turn / SECOND;
        let unit = if seconds == 1 { "second" } else { "seconds" };
        check(ctx, ctx.send(s.id, &format!(
            "You are haunted. Hold the key, right-click a key block and keep still for {seconds} {unit}."
        )));
        check(
            ctx,
            ctx.send(s.id, "Keys are in slot 9. Keep looking at the block. When the lights come on, switch to the candlestick in slot 2."),
        );
    }
    let choices = abilities::Kind::choices(s.ghost)
        .iter()
        .enumerate()
        .map(|(i, k)| format!("{} {}", i + 1, k.name()))
        .collect::<Vec<_>>()
        .join("   ");
    check(ctx, ctx.send(s.id, &choices));
}

pub(super) fn turn(ctx: &Ctx, r: &Round) {
    match r.phase {
        Phase::Hiding => {
            title(
                ctx,
                None,
                "The doors close",
                "Right-click 1–4 to choose a kit",
            );
            return;
        }
        Phase::Night => {
            title(ctx, None, "The night begins", "");
            let line = if r.hunter.is_some() {
                "The night begins. Select a key in slot 9."
            } else {
                "The night begins. Ghosts, select the sickle in slot 1. Haunted, use keys in slot 9."
            };
            check(ctx, ctx.broadcast(line));
        }
        Phase::Lights => {
            title(ctx, None, "The lights are on", "Fight back");
            for s in r.seats.iter().filter(|s| s.active() && s.ghost) {
                title(ctx, Some(s.id), "The lights are on", "Run or finish them");
            }
            let line = if r.hunter.is_some() {
                "The lights are on. Select the candlestick in slot 2. Strike the figure three times to win."
            } else {
                "The lights are on. Haunted, select the candlestick in slot 2 and attack the ghosts."
            };
            check(ctx, ctx.broadcast(line));
        }
        Phase::End => {
            let Some(v) = r.verdict else { return };
            let text = if !v.ghost_won() {
                "The haunted win"
            } else if r.hunter.is_some() {
                "The house wins"
            } else {
                "The ghosts win"
            };
            title(ctx, None, text, v.reason());
            check(ctx, ctx.broadcast(text));
            roll(ctx, r);
        }
    }
    clock(ctx, r);
}

pub(super) fn clock(ctx: &Ctx, r: &Round) {
    let left = r.deadline.saturating_sub(ctx.tick());
    let seconds = left.div_ceil(SECOND);
    let time = format!("{}:{:02}", seconds / 60, seconds % 60);
    let (text, color) = match r.phase {
        Phase::Hiding => (format!("Night in {time}"), BarColor::Purple),
        Phase::Night => (
            format!("Keys {} of {}", r.turned(), r.target),
            BarColor::Red,
        ),
        Phase::Lights => (format!("Lights on {time}"), BarColor::Yellow),
        Phase::End => (format!("Lobby in {time}"), BarColor::White),
    };
    check(
        ctx,
        ctx.boss_bar(
            None,
            0,
            Some(Bar {
                text,
                color,
                progress: left as f32 / (r.deadline - r.since) as f32,
            }),
        ),
    );
}

pub(super) fn line(ctx: &Ctx, s: &Seat, r: &Round) {
    let now = ctx.tick();
    if now < s.alert_until || r.hunter.as_ref().is_some_and(|h| h.warned.contains(&s.id)) {
        return;
    }
    let text = if let Some(o) = s.opening {
        format!(
            "Turning · {}%",
            100 * (r.settings.turn - o.due.saturating_sub(now)) / r.settings.turn
        )
    } else if r.phase == Phase::Hiding {
        if s.kind.is_none() {
            "Right-click 1–4 to choose a kit".into()
        } else if s.ghost {
            "Wait for the door slam".into()
        } else {
            "Hide before the night begins".into()
        }
    } else {
        abilities::status(s, now)
    };
    check(ctx, ctx.action_bar(Some(s.id), &text));
}

fn list(ctx: &Ctx, label: &str, entries: impl Iterator<Item = String>) {
    let prefix = format!("{label} · ");
    let mut line = prefix.clone();
    for entry in entries {
        if line.len() + entry.len() + 2 > 240 {
            check(ctx, ctx.broadcast(&line));
            line.truncate(prefix.len());
        }
        if line.len() > prefix.len() {
            line.push_str(", ");
        }
        line.push_str(&entry);
    }
    if line == prefix {
        line.push_str("none");
    }
    check(ctx, ctx.broadcast(&line));
}

fn roll(ctx: &Ctx, r: &Round) {
    list(
        ctx,
        "Keys",
        r.seats
            .iter()
            .filter(|s| !s.ghost)
            .map(|s| format!("{} ({})", s.name, s.completed)),
    );
    let house = r
        .hunter
        .as_ref()
        .and_then(|h| h.slayer)
        .and_then(|id| r.seats.iter().find(|s| s.id == id))
        .map(|s| format!("{} caught the house", s.name));
    list(
        ctx,
        "Caught",
        r.seats
            .iter()
            .filter_map(|s| Some(format!("{} caught {}", s.caught_by.as_ref()?, s.name)))
            .chain(house),
    );
}
