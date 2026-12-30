//! Never save a destination in mid-air, in a hazard or outside the estate.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use super::Round;
use atoll_game_sdk::Ctx;

pub(super) fn track(ctx: &Ctx, r: &mut Round, spare: &mut u8) {
    let now = ctx.tick();
    let count = r.seats.len();
    // Rotate the first floor check when many people are turning keys.
    // Testing the perimeter and retrying an arrival need no world queries.
    for offset in 0..count {
        let i = (now as usize + offset) % count;
        let s = &mut r.seats[i];
        if !s.active() {
            continue;
        }
        if s.resume_at != 0 {
            if now >= s.resume_at && (now - s.resume_at).is_multiple_of(5) {
                let _ = ctx.teleport(s.id, s.pos);
            }
        } else if !r.bounds.contains(s.pos) {
            s.opening = None;
            s.pos = s.last_safe;
            s.previous = s.pos;
            s.resume_at = now + 1;
            let _ = ctx.teleport(s.id, s.pos);
        } else if *spare > 0 && s.last_safe != s.pos {
            *spare -= 1;
            if ctx.can_stand(s.pos).unwrap_or(false) {
                s.last_safe = s.pos;
            }
        }
    }
}
