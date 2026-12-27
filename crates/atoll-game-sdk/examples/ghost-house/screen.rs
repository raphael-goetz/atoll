//! One public clock, one line per player. Progress takes priority over powers.

use super::{
    Life, Phase, Round, Seat, abilities, check,
    rules::{COLOURS, SECOND},
};
use atoll_game_sdk::{Bar, BarColor, Ctx, PlayerId, TitleCard, Vec3};

pub(super) fn ask(ctx: &Ctx, viewer: Option<PlayerId>, ticks: u64) {
    check(
        ctx,
        ctx.title(
            viewer,
            Some(TitleCard {
                text: "Haunt or be haunted?".into(),
                subtitle: "Right-click · 1 Haunt · 2 Be haunted".into(),
                fade_in: 0,
                stay: ticks as u32,
                fade_out: 0,
            }),
        ),
    );
}

pub(super) fn wish_clock(ctx: &Ctx, left: u64, duration: u64) {
    let seconds = left.div_ceil(SECOND);
    check(
        ctx,
        ctx.boss_bar(
            None,
            0,
            Some(Bar {
                text: format!("No click means either · {seconds}s"),
                color: BarColor::Purple,
                progress: left as f32 / duration as f32,
            }),
        ),
    );
}

pub(super) fn role(ctx: &Ctx, s: &Seat, phase: Phase) {
    if phase == Phase::Hiding && s.resume_at == 0 {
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
        if s.drafted {
            check(
                ctx,
                ctx.send(s.id, "Nobody wanted to haunt. The house chose you."),
            );
        }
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
        let intro = if s.alone && phase == Phase::Hiding {
            let goal = match s.turns {
                1 => "Turn one key",
                2 => "Turn two keys",
                3 => "Turn three keys",
                _ => "Turn four keys",
            };
            let first = if s.found { "lock" } else { "key" };
            let colour = colour.to_ascii_lowercase();
            format!("You are haunted. {goal}, then escape. Start with the {colour} {first}.")
        } else {
            format!("You are haunted. {colour} is your colour. {task}")
        };
        check(ctx, ctx.send(s.id, &intro));
        if s.kind.is_none() {
            let gifts = abilities::Kind::ALL
                .iter()
                .enumerate()
                .map(|(i, kind)| format!("{} {}", i + 1, kind.label()))
                .collect::<Vec<_>>()
                .join("   ");
            check(ctx, ctx.send(s.id, &gifts));
        }
    }
}

pub(super) fn turn(ctx: &Ctx, round: &Round) -> bool {
    match round.phase {
        // Private role cards arrive with the kits in the next few ticks.
        Phase::Hiding => {}
        Phase::Hunt => {
            let line = if let Some(hunter) = &round.hunter {
                format!(
                    "The hunt begins · {}s before the house wakes.",
                    hunter.tuning.grace_seconds
                )
            } else {
                "The hunt begins · The ghosts are loose.".into()
            };
            check(ctx, ctx.broadcast(&line));
        }
        Phase::Escape => {
            let line = if round.hunter.is_some() {
                "Lights on · Sprint for an exit. A hit or an arrow drives it away."
            } else {
                "Lights on · Run for an exit or fight the ghosts."
            };
            check(ctx, ctx.broadcast(line));
        }
        Phase::End => {
            let Some(v) = round.verdict else { return false };
            let text = if v.ghost_won() && round.hunter.is_some() {
                "The house wins"
            } else if v.ghost_won() {
                "The ghosts win"
            } else {
                "The haunted win"
            };
            if ctx
                .title(
                    None,
                    Some(TitleCard {
                        text: text.into(),
                        subtitle: v.reason().into(),
                        fade_in: 6,
                        stay: 100,
                        fade_out: 12,
                    }),
                )
                .is_err()
            {
                return false;
            }
        }
    }
    clock(ctx, round);
    true
}

pub(super) fn clock(ctx: &Ctx, round: &Round) {
    let (label, color) = match round.phase {
        Phase::Hiding => ("Hunt starts in", BarColor::Purple),
        Phase::Hunt => ("Hunt ·", BarColor::Red),
        Phase::Escape => ("Escape ·", BarColor::Yellow),
        Phase::End => ("Return ·", BarColor::White),
    };
    let ticks = round.deadline.saturating_sub(ctx.tick());
    let seconds = ticks.div_ceil(SECOND);
    let mut text = format!("{label} {}:{:02}", seconds / 60, seconds % 60);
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

// Space the first visit's hints over the quiet part of hiding. Use the
// remaining time so that a shorter round still ends on the right control.
fn hiding(s: &Seat, round: &Round, now: u64) -> String {
    let elapsed = now.saturating_sub(round.started);
    if (6 * SECOND..10 * SECOND).contains(&elapsed) {
        return "Type /pictures off to skip the scare picture and lightning".into();
    }
    if s.ghost {
        return "Held until the hunt · Listen for the door slam".into();
    }
    let Some(kind) = s.kind else {
        let choice = if s.alone && elapsed >= 10 * SECOND {
            "No choice yet? You’ll get Trail"
        } else if s.alone {
            "Right-click a gift · 4 shows the way"
        } else {
            "Right-click 1–6 to choose a gift"
        };
        return format!(
            "{choice} · {}s",
            round.choice_end.saturating_sub(now).div_ceil(SECOND)
        );
    };
    if elapsed < 6 * SECOND {
        return format!("{} · Your gift moved to slot 1", kind.name());
    }
    let colour = COLOURS[s.colour].0;
    let goal = if s.found { "lock" } else { "key" };
    if s.alone {
        let left = round.deadline.saturating_sub(now).div_ceil(SECOND);
        match left {
            0..=5 => return format!("{colour} {goal} · Look for the glint at zero"),
            6..=10 => return "Break its line of sight, then sneak away".into(),
            11..=15 => return "Scratching means it’s inside the wall".into(),
            16..=20 if s.found => return "Look for copper plates on the walls".into(),
            16..=20 => return "Hidden keys glint just above the floor".into(),
            21..=25 => return format!("Scout for the {colour} {goal} · {}", floor(s)),
            _ => {}
        }
    }
    let task = if kind == abilities::Kind::Locksmith {
        "Right-click 1 for a trail during the hunt"
    } else {
        "Right-click 1 to use your gift during the hunt"
    };
    format!("{} · {task}", kind.name())
}

fn floor(s: &Seat) -> &'static str {
    let y = if s.found {
        s.lock_at.y - 1.5
    } else {
        s.key_at.y
    };
    if y > s.pos.y + 2.0 {
        "Go up"
    } else if y < s.pos.y - 2.0 {
        "Go down"
    } else {
        "Search this floor"
    }
}

// A trail can start behind the player or cross a wall. Read the direction
// relative to their view only while the same private trail is active.
fn trail_hint(s: &Seat, look: Vec3) -> String {
    let target = s.target();
    let (x, z) = (target.x - s.pos.x, target.z - s.pos.z);
    let forward = look.x * x + look.z * z;
    let right = look.x * z - look.z * x;
    let direction = if x.hypot(z) < 1.0 {
        "Close by"
    } else if look.x.hypot(look.z) < 0.01 {
        "Look straight ahead"
    } else if -forward > right.abs() {
        "Turn around"
    } else if forward > 2. * right.abs() {
        "Straight ahead"
    } else if right > 0. {
        "Turn right"
    } else {
        "Turn left"
    };
    let goal = if s.found { "lock" } else { "key" };
    format!(
        "{} {goal} · {direction} · {}",
        COLOURS[s.colour].0,
        floor(s)
    )
}

pub(super) fn line(ctx: &Ctx, s: &Seat, round: &Round, visible: bool) {
    let now = ctx.tick();
    let trail = s.alone && abilities::following_trail(s, now);
    let look =
        if round.phase == Phase::Hunt && s.opening.is_none() && ((visible && s.has_key()) || trail)
        {
            ctx.look(s.id).ok()
        } else {
            None
        };
    let text = if let Some(lock) = s.opening {
        let tenths = lock.due.saturating_sub(now).div_ceil(2);
        let percent = 100 * (now - lock.start) / (lock.due - lock.start);
        format!("Opening · {percent}% · {}.{}s", tenths / 10, tenths % 10)
    } else if visible && s.near_key() {
        "Key nearby · Right-click the floor under the glint".into()
    } else if visible && s.has_key() && look.is_some_and(|v| s.aiming(v)) {
        "Lock in reach · Right-click with slot 9 and keep aiming".into()
    } else if round.phase == Phase::Hunt && now < s.missed_until {
        format!(
            "Face the {} glint within 3 blocks · Keep still while turning",
            COLOURS[s.colour].0
        )
    } else if trail && let Some(look) = look {
        trail_hint(s, look)
    } else if round.phase == Phase::Hiding {
        hiding(s, round, now)
    } else if round.lights && !s.ghost {
        let exits = "Run to the garden gate or cellar tunnel";
        if s.kind == Some(abilities::Kind::Locksmith) {
            exits.into()
        } else {
            format!("{} · {exits}", abilities::status(s, now))
        }
    } else if s.kind == Some(abilities::Kind::Locksmith) && s.opened {
        "Lock open · Help the others".into()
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
                line.push_str(" · ");
                line.push_str(floor(s));
            }
        }
        line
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

pub(super) fn roll(ctx: &Ctx, round: &Round) {
    list(
        ctx,
        "Escaped",
        round
            .seats
            .iter()
            .filter(|s| s.life == Life::Escaped)
            .map(|s| s.name.clone()),
    );
    list(
        ctx,
        "Turns",
        round
            .seats
            .iter()
            .filter(|s| s.completed > 0)
            .map(|s| format!("{} ({})", s.name, s.completed)),
    );
    if !round.route.carried {
        list(
            ctx,
            "Keys",
            round
                .seats
                .iter()
                .filter(|s| s.pickups > 0)
                .map(|s| format!("{} ({})", s.name, s.pickups)),
        );
    }
}
