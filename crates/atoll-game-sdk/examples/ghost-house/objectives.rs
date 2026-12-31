//! A block click and the accompanying main-hand item use arrive separately.
//! Reserve a vault when both arrive and check aim until it opens.

use super::{
    Gear, Phase, Round, SECOND, Seat, abilities, assets, check, combat, gear::KEY_SLOT,
    manor::distance2, rules::Opening,
};
use atoll_game_sdk::{BlockPos, Ctx, Dust, ItemUse, Prop, Sound, Vec3};

pub(super) struct Vault {
    pub(super) at: Vec3,
    face: [f64; 2],
    original: Option<u32>,
    confirmed: bool,
    // Closed, turning, open. Keep the IDs after resolving the map's facing.
    states: [u32; 3],
    requested: usize,
    verify_at: Option<u64>,
    pub(super) open: bool,
}

fn write(pos: BlockPos, state: u32) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        atoll_game_sdk::blocks::set_block(pos, state).is_ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (pos, state);
        true
    }
}

fn eye(pos: Vec3) -> Vec3 {
    Vec3 {
        y: pos.y + 1.62,
        ..pos
    }
}

impl Vault {
    pub(super) fn placed(&self) -> bool {
        self.confirmed
    }

    pub(super) fn new(at: Vec3, face: [f64; 2]) -> Self {
        Self {
            at,
            face,
            original: None,
            confirmed: false,
            states: [0; 3],
            requested: 0,
            verify_at: None,
            open: false,
        }
    }
    pub(super) fn block(&self) -> BlockPos {
        BlockPos {
            x: self.at.x.floor() as i32,
            y: self.at.y.floor() as i32,
            z: self.at.z.floor() as i32,
        }
    }
    fn place(&mut self, ctx: &Ctx) {
        let pos = self.block();
        let Ok(current) = ctx.block(pos) else { return };
        if self.original.is_none() && !self.resolve(ctx) {
            return;
        }
        // Queuing the write does not mean the chunk stayed loaded for delivery.
        // Keep the first sample for cleanup, including during an unconfirmed write.
        self.confirmed = current == self.states[0];
        if self.confirmed || write(pos, self.states[0]) {
            self.original.get_or_insert(current);
        }
    }
    fn resolve(&mut self, ctx: &Ctx) -> bool {
        let facing = match self.face {
            [1., _] => "east",
            [-1., _] => "west",
            [_, 1.] => "south",
            _ => "north",
        };
        for (i, state) in ["inactive", "unlocking", "ejecting"]
            .into_iter()
            .enumerate()
        {
            let name = format!(
                "minecraft:vault[facing={facing},ominous={},vault_state={state}]",
                i != 2
            );
            let Ok(id) = ctx.block_state(&name) else {
                return false;
            };
            self.states[i] = id;
        }
        true
    }
    fn request(&mut self, ctx: &Ctx, state: usize) {
        if write(self.block(), self.states[state]) {
            self.requested = state;
            // An input and the next tick can share one delivery batch.
            // The native mock has no block writer. Host tests exercise delivery.
            self.verify_at = cfg!(target_arch = "wasm32").then(|| ctx.tick() + 2);
        }
    }
    fn surface(&self) -> Vec3 {
        Vec3 {
            x: self.at.x + self.face[0] * 0.55,
            z: self.at.z + self.face[1] * 0.55,
            ..self.at
        }
    }
    fn visible(&self, ctx: &Ctx, from: Vec3) -> bool {
        let side = (from.x - self.at.x) * self.face[0] + (from.z - self.at.z) * self.face[1];
        side >= 0.5 && ctx.line_clear(from, self.surface()).unwrap_or(false)
    }
    fn aim(&self, ctx: &Ctx, s: &Seat) -> Result<(), &'static str> {
        let p = eye(s.pos);
        let d2 = distance2(self.at, p);
        if d2 > 12.25 {
            return Err("Too far. Move closer and right-click again.");
        }
        if !self.visible(ctx, p) {
            return Err("Get a clear view of the keyhole and right-click again.");
        }
        let aim = "Keep looking at the keyhole. Right-click again.";
        let v = ctx.look(s.id).map_err(|_| aim)?;
        let dot = (self.at.x - p.x) * v.x + (self.at.y - p.y) * v.y + (self.at.z - p.z) * v.z;
        if dot > 0. && d2 - dot * dot <= 0.55 * 0.55 {
            Ok(())
        } else {
            Err(aim)
        }
    }
}

// Read at most four original blocks and twelve state IDs per tick. Rotate
// even when a chunk is unavailable so other floors can still be prepared.
pub(super) fn place(ctx: &Ctx, r: &mut Round) {
    let count = r.vaults.len();
    let first = r.cursor;
    r.cursor = (first + 4) % count;
    for offset in 0..4.min(count) {
        let v = &mut r.vaults[(first + offset) % count];
        if !v.placed() {
            v.place(ctx);
        }
    }
}

pub(super) fn reset(r: &mut Round) -> bool {
    for v in r
        .vaults
        .iter_mut()
        .filter(|v| v.original.is_some())
        .take(16)
    {
        if let Some(old) = v.original
            && write(v.block(), old)
        {
            v.original = None;
            v.confirmed = false;
        }
    }
    r.vaults.iter().all(|v| v.original.is_none())
}

fn retry(ctx: &Ctx, s: &mut Seat, message: &str) {
    s.alert_until = ctx.tick() + 2 * SECOND;
    check(ctx, ctx.action_bar(Some(s.id), message));
}

pub(super) fn interrupt(ctx: &Ctx, s: &mut Seat, message: &str) {
    if s.opening.take().is_some() && s.active() {
        retry(ctx, s, message);
    }
}

pub(super) const HIT: &str = "A hit stopped the turn. Right-click again.";
pub(super) const MOVED: &str = "You moved. Stand still and right-click again.";

pub(super) fn click(ctx: &Ctx, r: &mut Round, used: &ItemUse, gear: &Gear) {
    let Some(i) = r.seat(used.player) else { return };
    let now = ctx.tick();
    let Some((index, tick)) = r.seats[i].clicked.take() else {
        return;
    };
    if r.phase != Phase::Night || now >= r.deadline || now > tick + 1 {
        return;
    }
    let busy = r
        .seats
        .iter()
        .any(|s| s.opening.is_some_and(|o| o.index == index));
    let v = &mut r.vaults[index];
    let s = &mut r.seats[i];
    if !s.active() || s.keys == 0 || s.opening.is_some() {
        return;
    }
    if used.slot != KEY_SLOT || used.item != gear.item(assets::KEY) {
        return retry(ctx, s, "Hold the key in slot 9 and right-click again.");
    }
    if v.open {
        return retry(ctx, s, "This vault is open. Try another vault.");
    }
    if busy {
        return retry(ctx, s, "Someone is turning a key here. Try another vault.");
    }
    if !v.placed() || !s.equipped || !s.sample_position(ctx) {
        return retry(ctx, s, "Not ready yet. Right-click again in a moment.");
    }
    if let Err(message) = v.aim(ctx, s) {
        return retry(ctx, s, message);
    }
    s.alert_until = 0;
    abilities::reveal(ctx, s);
    s.opening = Some(Opening {
        index,
        from: s.pos,
        due: now + r.settings.turn,
    });
    if v.requested != 1 {
        v.request(ctx, 1);
    }
    for ghost in r.seats.iter_mut().filter(|s| s.ghost && s.active()) {
        let distance = distance2(v.at, ghost.pos).sqrt().round();
        let dy = v.at.y - eye(ghost.pos).y;
        let floor = if dy > 2. {
            "above"
        } else if dy < -2. {
            "below"
        } else {
            "this floor"
        };
        ghost.alert_until = now + 2 * SECOND;
        check(
            ctx,
            ctx.action_bar(
                Some(ghost.id),
                &format!("Key · {distance} blocks · {floor}"),
            ),
        );
        check(
            ctx,
            ctx.sound(
                Some(ghost.id),
                Sound::new(assets::sound(assets::LOCK, gear.released())).at(v.at),
            ),
        );
    }
}

// Cancellations (including a departing player) leave no reservation behind.
// Simultaneous completions count together before the phase decision.
pub(super) fn progress(ctx: &Ctx, r: &mut Round, spare: &mut u8) -> bool {
    let now = ctx.tick();
    let mut turning = 0_u32;
    let mut changed = false;
    for s in &mut r.seats {
        let Some(o) = s.opening else { continue };
        let v = &mut r.vaults[o.index];
        if now >= r.deadline || !s.active() {
            s.opening = None;
        } else if distance2(s.pos, o.from) > 0.25 {
            interrupt(ctx, s, MOVED);
        } else if let Err(message) = v.aim(ctx, s) {
            interrupt(ctx, s, message);
        } else if now < o.due {
            turning |= 1 << o.index;
        } else {
            s.opening = None;
            s.keys -= 1;
            s.completed += 1;
            s.equipped = false;
            v.open = true;
            changed = true;
            combat::stat(ctx, s.id, "locks", 1);
        }
    }
    if r.turned() < r.target {
        sync(ctx, r, turning, spare);
    }
    if changed {
        check(ctx, ctx.broadcast("Key turned"));
    }
    changed
}

// Leave space for every player's weapon, health and vision on the last
// turn. Finish any simultaneous vault changes on subsequent ticks.
pub(super) fn show_open(ctx: &Ctx, r: &mut Round, spare: &mut u8) {
    sync(ctx, r, 0, spare);
}

// Rotate past unavailable chunks. A new turn or cancellation supersedes
// any unconfirmed write, even if the old block still looks right for now.
fn sync(ctx: &Ctx, r: &mut Round, turning: u32, spare: &mut u8) {
    let now = ctx.tick();
    let count = r.vaults.len();
    // Leave room to resolve and read three lamps per tick during the wave.
    let reserve = if r.lights && now <= r.since + 3 * SECOND {
        6
    } else {
        0
    };
    let mut reads = spare.saturating_sub(reserve).min(4);
    let mut writes = 4;
    for offset in 0..count {
        let i = (now as usize + offset) % count;
        let v = &mut r.vaults[i];
        let state = if v.open {
            2
        } else {
            usize::from(turning & (1 << i) != 0)
        };
        if v.requested == state {
            if reads == 0 || v.verify_at.is_none_or(|due| now < due) {
                continue;
            }
            reads -= 1;
            *spare -= 1;
            let Ok(current) = ctx.block(v.block()) else {
                continue;
            };
            if current == v.states[state] {
                v.verify_at = None;
                continue;
            }
        }
        v.request(ctx, state);
        writes -= 1;
        if writes == 0 {
            break;
        }
    }
}

// Sample each seat every five ticks. Give the listener whose tick is due
// first use of the remaining rays, so a crowded room cannot starve a seat.
pub(super) fn hints(ctx: &Ctx, r: &Round, spare: &mut u8) {
    let first = ctx.tick() % SECOND;
    let mut nearby = Vec::new();
    for offset in (0..SECOND).step_by(5) {
        let i = ((first + offset) % SECOND) as usize;
        let Some(s) = r.seats.get(i) else { continue };
        if !s.active() || s.keys == 0 || s.opening.is_some() {
            continue;
        }
        let p = eye(s.pos);
        nearby.clear();
        for v in r.vaults.iter().filter(|v| !v.open && v.placed()) {
            let d = distance2(v.at, p);
            if d <= 64. {
                nearby.push((d, v));
            }
        }
        nearby.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        if offset == 0
            && let Some((_, v)) = nearby.first()
        {
            let mut tick = Sound::new("minecraft:block.note_block.hat").at(v.at);
            tick.volume = 0.3;
            check(ctx, ctx.sound(Some(s.id), tick));
        }
        // The nearest vault ticks through a wall. Keep looking for the
        // nearest exposed keyhole even when the ticking one is hidden.
        for &(d, v) in &nearby {
            if d > 16. || *spare < 2 {
                break;
            }
            *spare -= 2;
            if v.visible(ctx, p) {
                let mut dust = Dust::point(v.surface(), 3, 0xffdb77);
                dust.spread = 0.11;
                check(ctx, ctx.particles(Some(s.id), dust));
                break;
            }
        }
    }
}

// Pick up a whole pile once. The seat that died keeps its last safe position,
// so the ledger needs at most one pile per player, even after a chain of deaths.
pub(super) fn pickup(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    for i in 0..r.seats.len() {
        if r.seats[i].dropped == 0 {
            continue;
        }
        let pos = r.seats[i].pos;
        if let Some(j) = r
            .seats
            .iter()
            .position(|s| s.active() && !s.ghost && s.resume_at == 0 && distance2(s.pos, pos) <= 1.)
        {
            let count = std::mem::take(&mut r.seats[i].dropped);
            let s = &mut r.seats[j];
            s.keys += count;
            s.equipped = gear.equip(ctx, s, r.phase);
            check(
                ctx,
                ctx.sound(
                    Some(s.id),
                    Sound::new(assets::sound(assets::PICKUP, gear.released())),
                ),
            );
        }
    }
}

// Slots 0 and 1 belong to the house. Share the remaining private displays
// fairly. Show everyone their nearest pile before assigning second choices.
// Gold sparks remain visible even if more than 30 viewer/pile pairs exist.
pub(super) fn drops(ctx: &Ctx, r: &mut Round, gear: &Gear) {
    let visible = !r.lights && r.phase != Phase::End && r.seats.iter().any(|s| s.dropped > 0);
    if !visible && r.drops.iter().all(Option::is_none) {
        return;
    }
    let mut desired = [None; 30];
    if visible {
        let viewers = r.seats.iter().filter(|s| s.active() && !s.ghost);
        let stride = viewers.clone().count();
        let mut piles = Vec::new();
        for (i, s) in viewers.enumerate() {
            piles.clear();
            piles.extend(
                r.seats
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.dropped > 0)
                    .map(|(j, p)| (distance2(s.pos, p.pos).to_bits(), j)),
            );
            piles.sort_unstable();
            for (rank, &(_, j)) in piles.iter().enumerate() {
                if let Some(slot) = desired.get_mut(i + rank * stride) {
                    *slot = Some((s.id, j));
                }
                if ctx.tick() % 16 == i as u64 {
                    let pos = r.seats[j].pos;
                    let at = Vec3 {
                        y: pos.y + 0.65,
                        ..pos
                    };
                    check(ctx, ctx.particles(Some(s.id), Dust::point(at, 3, 0xffdb77)));
                }
            }
        }
    }
    for (i, (old, next)) in r
        .drops
        .iter_mut()
        .zip(desired)
        .enumerate()
        .filter(|(_, (old, next))| **old != *next)
        .take(6)
    {
        let slot = 2 + i as u8;
        let request = if let Some((viewer, j)) = next {
            let at = r.seats[j].pos;
            let mut prop = Prop::new(
                gear.item(assets::KEY),
                Vec3 {
                    y: at.y + 0.65,
                    ..at
                },
            );
            prop.full_bright = true;
            ctx.show_prop(slot, Some(viewer), prop)
        } else {
            ctx.remove_prop(slot)
        };
        if request.is_ok() {
            *old = next;
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{HIT, KEY_SLOT, MOVED, assets};
    use crate::tests::{Game, begin_hunt, move_to, state, turn, use_item, with_options};
    use atoll_game_sdk::{BlockUse, HitInfo, InputEvent, Vec3, play::Action};

    fn line(g: &mut Game, seat: usize) -> String {
        let player = state(g).seats[seat].id;
        g.mock()
            .take()
            .into_iter()
            .rev()
            .find_map(|action| match action {
                Action::ActionBar(Some(id), text) if id == player => Some(text),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn failed_clicks_explain_how_to_retry_without_taking_a_key() {
        let mut g = with_options(3, &[]);
        begin_hunt(&mut g);
        let player = state(&g).seats[1].id;
        let at = state(&g).vaults[0].at;
        let pos = state(&g).vaults[0].block();
        for (dz, hint) in [(-4., "Move closer"), (1., "clear view of the keyhole")] {
            move_to(
                &mut g,
                1,
                Vec3 {
                    x: at.x,
                    y: at.y - 1.5,
                    z: at.z + dz,
                },
            );
            g.on_input(InputEvent::BlockUsed(BlockUse { player, pos }));
            use_item(&mut g, 1, assets::KEY, KEY_SLOT);
            let text = line(&mut g, 1);
            assert!(text.contains(hint) && text.contains("right-click again"));
        }
        turn(&mut g, 2, 0);
        turn(&mut g, 1, 0);
        assert!(line(&mut g, 1).contains("Try another vault"));
        let s = &state(&g).seats[1];
        assert!(s.opening.is_none());
        assert_eq!(s.keys, 3);
        assert!(state(&g).seats[2].opening.is_some());
    }

    #[test]
    fn an_interruption_replaces_progress_until_the_player_tries_again() {
        let mut g = with_options(2, &[]);
        begin_hunt(&mut g);
        let start = state(&g).since.next_multiple_of(super::SECOND);
        let player = state(&g).seats[1].id;
        let attacker = Some(state(&g).seats[0].id);
        turn(&mut g, 1, 0);
        let mut pos = state(&g).seats[1].pos;
        pos.z -= 1.;
        move_to(&mut g, 1, pos);
        // The kit status is also due on this tick.
        g.tick(start + 1);
        assert_eq!(line(&mut g, 1), MOVED);
        turn(&mut g, 1, 0);
        g.tick(start + 5);
        assert!(line(&mut g, 1).starts_with("Turning"));
        g.mock().look.insert(
            player,
            Vec3 {
                x: 1.,
                y: 0.,
                z: 0.,
            },
        );
        g.tick(start + 6);
        assert!(line(&mut g, 1).contains("Keep looking"));
        turn(&mut g, 1, 0);
        g.on_input(InputEvent::Hit(HitInfo {
            player,
            attacker,
            damage: 1.,
        }));
        assert_eq!(line(&mut g, 1), HIT);
        assert_eq!(state(&g).seats[1].keys, 4);
        turn(&mut g, 1, 0);
        g.tick(start + 6 + state(&g).settings.turn);
        assert_eq!(state(&g).seats[1].keys, 3);
    }
}
