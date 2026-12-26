//! One public clock, one line per player. Progress takes priority over powers.

use super::{
    Life, Phase, Round, Seat, abilities, check,
    rules::{COLOURS, SECOND},
};
use atoll_game_sdk::{Bar, BarColor, Ctx, TitleCard};

pub(super) fn role(ctx: &Ctx, s: &Seat, phase: Phase) {
    if phase == Phase::Hiding {
        let (text, subtitle) = if s.alone {
            ("You are alone".into(), "The house is not")
        } else if s.ghost {
            ("Ghost".into(), "Wait for the hunt. Strike with slot 1.")
        } else {
            let colour = COLOURS[s.colour].0;
            let goal = if s.found { "lock" } else { "key" };
            let hint = if s.kind.is_some() {
                "Hide. Use slot 1 when the hunt starts."
            } else {
                "Right-click a gift in slots 1–6. Then hide."
            };
            (format!("{colour} {goal}"), hint)
        };
        check(
            ctx,
            ctx.title(
                Some(s.id),
                Some(TitleCard {
                    text,
                    subtitle: subtitle.into(),
                    fade_in: 3,
                    stay: 88,
                    fade_out: 9,
                }),
            ),
        );
    }
    if s.ghost {
        let names = abilities::POWERS.map(|p| p.0).join(" · ");
        let task = if phase == Phase::Hiding {
            "Hunt them before they escape."
        } else {
            "Stop the escape."
        };
        check(
            ctx,
            ctx.send(
                s.id,
                &format!("You are a ghost. {task} Right-click slots 2–5 · {names}"),
            ),
        );
    } else {
        let colour = COLOURS[s.colour].0;
        let task = if phase == Phase::Escape {
            "Run to the garden gate or cellar tunnel."
        } else if s.opened {
            "Your lock is open. Help the others."
        } else if phase == Phase::Hiding && s.found {
            "At zero, find the glint. Use slot 9 on the lock and keep aiming."
        } else if phase == Phase::Hiding {
            "At zero, look for a glint and right-click the floor to take your key."
        } else if s.found {
            "Find the glint. Right-click with slot 9 and keep aiming."
        } else {
            "Find the glint and right-click the floor to take your key."
        };
        check(
            ctx,
            ctx.send(
                s.id,
                &format!("You are haunted. {colour} is your colour. {task}"),
            ),
        );
        if s.kind.is_none() {
            check(
                ctx,
                ctx.send(
                    s.id,
                    "1 Dash · 2 Vanish · 3 Sense · 4 Trail · 5 Mend · 6 Snare",
                ),
            );
        }
    }
}

pub(super) fn turn(ctx: &Ctx, round: &Round) {
    let (text, subtitle) = match round.phase {
        // The private role cards arrive with the kits in the next few ticks.
        Phase::Hiding => return clock(ctx, round),
        Phase::Hunt if round.hunter.is_some() => (
            "The hunt begins",
            "Sneak out of sight. A knock means it’s in the wall.",
        ),
        Phase::Hunt if round.seats.iter().any(Seat::has_key) => {
            ("The hunt begins", "The ghosts are loose. Watch the locks.")
        }
        Phase::Hunt => (
            "The hunt begins",
            "Find your key. Turn it in the matching lock.",
        ),
        Phase::Escape if round.hunter.is_some() => (
            "Lights on",
            "Run for an exit. Hit the shape or shoot through it!",
        ),
        Phase::Escape => ("Lights on", "Run for the garden gate or the cellar tunnel!"),
        Phase::End => {
            let Some(v) = round.verdict else {
                return;
            };
            (
                if v.ghost_won() && round.hunter.is_some() {
                    "The house wins"
                } else if v.ghost_won() {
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
                stay: if round.phase == Phase::End { 100 } else { 45 },
                fade_out: 12,
            }),
        ),
    );
    check(ctx, ctx.broadcast(&format!("{text} · {subtitle}")));
    clock(ctx, round);
}

pub(super) fn clock(ctx: &Ctx, round: &Round) {
    let (label, color) = match round.phase {
        Phase::Hiding => ("Hunt starts in", BarColor::Purple),
        Phase::Hunt => ("Hunt", BarColor::Red),
        Phase::Escape => ("Escape", BarColor::Yellow),
        Phase::End => ("Return", BarColor::White),
    };
    let ticks = round.deadline.saturating_sub(ctx.tick());
    let seconds = ticks.div_ceil(SECOND);
    let mut text = format!("{label} · {}:{:02}", seconds / 60, seconds % 60);
    if round.phase == Phase::Hunt || (round.phase == Phase::Hiding && round.hunter.is_some()) {
        let (open, required) = round.locks();
        text.push_str(&format!(" · Turns {open}/{required}"));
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
        "Lock in reach · Right-click slot 9 and keep aiming".into()
    } else if round.phase == Phase::Hiding {
        if (6 * SECOND..10 * SECOND).contains(&now.saturating_sub(round.started)) {
            "Type /pictures off to skip the scare picture and lightning".into()
        } else if s.ghost {
            "Hunt at zero · Strike with 1 · Right-click 2–5 for powers".into()
        } else if let Some(kind) = s.kind {
            let task = if kind == abilities::Kind::Locksmith {
                "Right-click 1 for a trail at zero"
            } else {
                "Hide until zero"
            };
            format!(
                "{} · {task} · {} {}",
                kind.name(),
                COLOURS[s.colour].0,
                if s.found { "lock" } else { "key" }
            )
        } else {
            let choice = if s.alone {
                "Right-click a gift · 4 shows the way"
            } else {
                "Right-click 1–6 to choose a gift"
            };
            format!(
                "{choice} · {}s",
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
            if s.alone && !s.opened {
                // A lone player has nobody to call out a glint on another
                // storey. The Locksmith's trail still gives the direction.
                let y = if s.found {
                    s.lock_at.y - 1.5
                } else {
                    s.key_at.y
                };
                line.push_str(if y > s.pos.y + 2.0 {
                    " · Go up"
                } else if y < s.pos.y - 2.0 {
                    " · Go down"
                } else {
                    " · Search this floor"
                });
            }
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
                s.found || s.completed > 0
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
