//! One public clock, one line per player. Progress takes priority over powers.

use super::{
    Life, Phase, Round, Seat, abilities, check,
    rules::{COLOURS, SECOND},
};
use atoll_game_sdk::{Bar, BarColor, Ctx, TitleCard};

pub(super) fn role(ctx: &Ctx, s: &Seat, phase: Phase) {
    if s.ghost {
        let names = abilities::POWERS.map(|p| p.0).join(" · ");
        let task = if phase == Phase::Hiding {
            "Wait for the hunt."
        } else {
            "Stop the escape."
        };
        check(
            ctx,
            ctx.send(
                s.id,
                &format!("You are a ghost. {task} Slots 2–5 · {names}"),
            ),
        );
    } else {
        let colour = COLOURS[s.colour].0;
        let task = s
            .kind
            .map_or("Use an item to choose your gift.", |k| k.name());
        check(
            ctx,
            ctx.send(
                s.id,
                &format!("You are haunted. {colour} is your colour. {task}"),
            ),
        );
        if s.kind.is_none() {
            let choices = abilities::Kind::ALL.map(|k| k.name()).join(" · ");
            check(ctx, ctx.send(s.id, &choices));
        }
    }
}

pub(super) fn turn(ctx: &Ctx, round: &Round) {
    let (text, subtitle) = match round.phase {
        Phase::Hiding => ("Hide", "The house is listening"),
        Phase::Hunt if round.seats.iter().any(Seat::has_key) => {
            ("The hunt begins", "Find your lock. Use the key in slot 9.")
        }
        Phase::Hunt => (
            "The hunt begins",
            "Find your key. Turn it in the matching lock.",
        ),
        Phase::Escape => ("Lights on", "Run for the garden gate or the cellar tunnel!"),
        Phase::End => {
            let Some(v) = round.verdict else {
                return;
            };
            (
                if v.ghost_won() {
                    "The ghosts win"
                } else {
                    "The haunted win"
                },
                v.reason(),
            )
        }
    };
    check(
        ctx,
        ctx.title(
            None,
            Some(TitleCard {
                text: text.into(),
                subtitle: subtitle.into(),
                fade_in: 6,
                stay: 45,
                fade_out: 12,
            }),
        ),
    );
    check(ctx, ctx.broadcast(&format!("{text} · {subtitle}")));
    clock(ctx, round);
}

pub(super) fn clock(ctx: &Ctx, round: &Round) {
    let (label, color) = match round.phase {
        Phase::Hiding => ("Hide", BarColor::Purple),
        Phase::Hunt => ("Hunt", BarColor::Red),
        Phase::Escape => ("Escape", BarColor::Yellow),
        Phase::End => ("Return", BarColor::White),
    };
    let ticks = round.deadline.saturating_sub(ctx.tick());
    let seconds = ticks.div_ceil(SECOND);
    let mut text = format!("{label} · {}:{:02}", seconds / 60, seconds % 60);
    if round.phase == Phase::Hunt {
        let (open, required) = round.locks();
        text.push_str(&format!(" · Locks {open}/{required}"));
    }
    check(
        ctx,
        ctx.boss_bar(
            None,
            0,
            Some(Bar {
                text,
                color,
                progress: ticks as f32 / (round.deadline - round.since) as f32,
            }),
        ),
    );
}

pub(super) fn line(ctx: &Ctx, s: &Seat, round: &Round) {
    let now = ctx.tick();
    let text = if let Some(lock) = s.opening {
        let tenths = lock.due.saturating_sub(now).div_ceil(2);
        let percent = 100 * (now - lock.start) / (lock.due - lock.start);
        format!("Opening · {percent}% · {}.{}s", tenths / 10, tenths % 10)
    } else if round.phase == Phase::Hunt && s.near_key() {
        "Key nearby · Right-click the floor under the glint".into()
    } else if round.phase == Phase::Hunt && s.has_key() && ctx.look(s.id).is_ok_and(|v| s.aiming(v))
    {
        "Lock in reach · Use the key in slot 9".into()
    } else if round.phase == Phase::Hiding {
        if s.ghost {
            "The hunt will set you free".into()
        } else if let Some(kind) = s.kind {
            format!(
                "{} · {} · Find somewhere to hide",
                kind.name(),
                COLOURS[s.colour].0
            )
        } else {
            format!(
                "Choose a gift · {}s",
                round.choice_end.saturating_sub(now).div_ceil(SECOND)
            )
        }
    } else if s.kind == Some(abilities::Kind::Locksmith) && (round.lights || s.opened) {
        if round.lights {
            "Run to the garden gate or the cellar tunnel".into()
        } else {
            "Lock open · Help the others".into()
        }
    } else {
        let mut line = abilities::status(s, now);
        if !s.ghost && round.phase != Phase::Escape {
            let goal = if s.opened {
                "open"
            } else if s.found {
                "lock · key in slot 9"
            } else {
                "key"
            };
            line.push_str(&format!(" · {} {goal}", COLOURS[s.colour].0));
        }
        line
    };
    check(ctx, ctx.action_bar(Some(s.id), &text));
}

pub(super) fn roll(ctx: &Ctx, round: &Round) {
    for (label, escaped) in [("Escaped", true), ("Keys", false)] {
        let mut line = format!("{label} · ");
        let mut empty = true;
        for s in round.seats.iter().filter(|s| {
            if escaped {
                s.life == Life::Escaped
            } else {
                s.found
            }
        }) {
            if line.len() + s.name.len() + 2 > 240 {
                check(ctx, ctx.broadcast(&line));
                line.clear();
                empty = true;
            }
            if !empty {
                line.push_str(", ");
            }
            line.push_str(&s.name);
            empty = false;
        }
        if empty {
            line.push_str("none");
        }
        check(ctx, ctx.broadcast(&line));
    }
}
