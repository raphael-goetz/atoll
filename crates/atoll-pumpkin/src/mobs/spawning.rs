//! Natural spawning from the rules of the release. Every attempt that spawns
//! nothing has one reason per rule, which operators read in the server log.

use std::{collections::BTreeMap, fmt};

use atoll_content::{Key, SpawnRule};
use atoll_types::ContentId;

/// Ticks between two attempts.
pub(super) const INTERVAL: u64 = 20;
/// Most mobs of all kinds that natural spawning keeps alive on one server.
pub const MAX_NATURAL: usize = 64;
/// Distance in blocks from the chosen player to a spawn position.
pub(super) const RING: std::ops::Range<f64> = 12.0..32.0;
/// No natural spawn this close to any player, and no player sees one appear.
pub(super) const CLEARANCE: f64 = 12.;
/// A naturally spawned mob disappears when every player is farther away.
pub(super) const DESPAWN: f64 = 128.;
/// Ticks between two log lines about the same rule.
pub(super) const QUIET: u64 = 1200;

/// Why a spawn rule placed no mob in its last attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpawnRefusal {
    /// The server profile runs without natural spawning.
    Disabled,
    /// The game rule `spawn_mobs` of the world is off.
    GameRule,
    /// No player is online, so no place is near one.
    NoPlayers,
    /// The chosen place has no loaded ground with room above it.
    NoGround,
    /// The chosen place is outside the world border.
    Border,
    /// The body does not fit at the chosen place.
    NoRoom,
    /// The place is too close to a player.
    TooClose,
    /// The place is in this other biome.
    Biome(String),
    /// The place has this light level, outside the range of the rule.
    Light(u8),
    /// This many mobs of the kind are alive, which is the cap of the rule.
    KindCap(u32),
    /// The server has as many natural mobs as it keeps alive in total.
    ServerCap,
    /// Another rule won the draw for this place.
    Outdrawn,
    /// The server could not place the mob, for this reason.
    Rejected(String),
}

impl fmt::Display for SpawnRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("natural spawning is off in this server profile"),
            Self::GameRule => f.write_str("the game rule spawn_mobs is off"),
            Self::NoPlayers => f.write_str("no player is online"),
            Self::NoGround => f.write_str("no loaded ground with room above it near the player"),
            Self::Border => f.write_str("the chosen place is outside the world border"),
            Self::NoRoom => f.write_str("the body does not fit at the chosen place"),
            Self::TooClose => write!(f, "a player is within {CLEARANCE} blocks"),
            Self::Biome(found) => write!(f, "the biome there is {found}"),
            Self::Light(found) => write!(f, "the light level there is {found}"),
            Self::KindCap(alive) => write!(f, "{alive} mobs of this kind are alive, the cap"),
            Self::ServerCap => write!(f, "{MAX_NATURAL} natural mobs are alive, the server's cap"),
            Self::Outdrawn => f.write_str("another rule was drawn for this place"),
            Self::Rejected(reason) => write!(f, "the server could not place the mob: {reason}"),
        }
    }
}

/// State of one spawn rule for operators and tests.
#[derive(Clone, Debug, PartialEq)]
pub struct SpawnRuleReport {
    /// Kind of mob.
    pub mob: ContentId,
    /// Its content key.
    pub key: Key,
    /// Zero-based position in the definition.
    pub rule: usize,
    /// Mobs this rule spawned since the start.
    pub spawned: u64,
    /// Attempts that spawned nothing.
    pub refused: u64,
    /// Outcome of the last attempt: `None` before the first one and after a
    /// spawn.
    pub last: Option<SpawnRefusal>,
}

/// A place that has ground and room for a player.
pub(super) struct Site {
    pub(super) biome: String,
    pub(super) light: u8,
    /// Distance to the nearest player.
    pub(super) player: f64,
}

/// Everything but the room for the body, which only the world knows.
pub(super) fn check(
    rule: &SpawnRule,
    site: &Site,
    alive: usize,
    natural: usize,
) -> Result<(), SpawnRefusal> {
    let alive = u32::try_from(alive).unwrap_or(u32::MAX);
    if alive >= rule.max_alive {
        return Err(SpawnRefusal::KindCap(alive));
    }
    if natural >= MAX_NATURAL {
        return Err(SpawnRefusal::ServerCap);
    }
    if site.player < CLEARANCE {
        return Err(SpawnRefusal::TooClose);
    }
    if site.biome != rule.biome.as_str() {
        return Err(SpawnRefusal::Biome(site.biome.clone()));
    }
    if !(rule.min_light..=rule.max_light).contains(&site.light) {
        return Err(SpawnRefusal::Light(site.light));
    }
    Ok(())
}

/// Index of the rule that `roll`, a number below the sum of weights, selects.
pub(super) fn draw(weights: &[u32], mut roll: u64) -> Option<usize> {
    weights.iter().position(|&weight| {
        let hit = roll < u64::from(weight);
        roll = roll.saturating_sub(weight.into());
        hit
    })
}

/// Outcomes per rule, and which of them the log has already seen.
#[derive(Default)]
pub(super) struct Ledger(BTreeMap<(ContentId, usize), Entry>);

#[derive(Default)]
struct Entry {
    spawned: u64,
    refused: u64,
    last: Option<SpawnRefusal>,
    logged: Option<(std::mem::Discriminant<SpawnRefusal>, u64)>,
}

impl Ledger {
    pub(super) fn spawned(&mut self, mob: ContentId, rule: usize) {
        let entry = self.0.entry((mob, rule)).or_default();
        entry.spawned += 1;
        entry.last = None;
    }

    /// Count a refusal. Returns whether to log it: when its kind differs from
    /// the last logged one, and at most once per [`QUIET`] ticks.
    pub(super) fn refused(
        &mut self,
        mob: ContentId,
        rule: usize,
        refusal: SpawnRefusal,
        tick: u64,
    ) -> bool {
        let entry = self.0.entry((mob, rule)).or_default();
        entry.refused += 1;
        let kind = std::mem::discriminant(&refusal);
        entry.last = Some(refusal);
        let log = entry
            .logged
            .is_none_or(|(known, at)| known != kind && tick >= at + QUIET);
        if log {
            entry.logged = Some((kind, tick));
        }
        log
    }

    pub(super) fn report(&self, mob: ContentId, key: &Key, rule: usize) -> SpawnRuleReport {
        let entry = self.0.get(&(mob, rule));
        SpawnRuleReport {
            mob,
            key: key.clone(),
            rule,
            spawned: entry.map_or(0, |e| e.spawned),
            refused: entry.map_or(0, |e| e.refused),
            last: entry.and_then(|e| e.last.clone()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn rule() -> SpawnRule {
        SpawnRule {
            biome: "minecraft:plains".parse().unwrap(),
            min_light: 0,
            max_light: 7,
            weight: 1,
            max_alive: 2,
        }
    }

    #[test]
    fn every_condition_of_a_rule_has_its_own_refusal() {
        let site = |biome: &str, light, player| Site {
            biome: biome.to_owned(),
            light,
            player,
        };
        let plains = "minecraft:plains";
        for (site, alive, natural, expected) in [
            (site(plains, 7, 20.), 1, 63, Ok(())),
            (site(plains, 0, 12.), 0, 0, Ok(())),
            (site(plains, 8, 20.), 0, 0, Err(SpawnRefusal::Light(8))),
            (
                site("minecraft:desert", 0, 20.),
                0,
                0,
                Err(SpawnRefusal::Biome("minecraft:desert".into())),
            ),
            (site(plains, 0, 11.), 0, 0, Err(SpawnRefusal::TooClose)),
            (site(plains, 0, 20.), 2, 2, Err(SpawnRefusal::KindCap(2))),
            (site(plains, 0, 20.), 0, 64, Err(SpawnRefusal::ServerCap)),
        ] {
            assert_eq!(check(&rule(), &site, alive, natural), expected);
        }
    }

    #[test]
    fn weights_decide_the_draw() {
        let picks: Vec<_> = (0..5).map(|roll| draw(&[1, 3], roll)).collect();
        assert_eq!(picks, [Some(0), Some(1), Some(1), Some(1), None]);
    }

    #[test]
    fn the_log_gets_a_changed_reason_once_a_minute() {
        let mut ledger = Ledger::default();
        let mob = ContentId::generate();
        assert!(ledger.refused(mob, 0, SpawnRefusal::Light(9), 0));
        assert!(!ledger.refused(mob, 0, SpawnRefusal::Light(8), 5000));
        assert!(ledger.refused(mob, 0, SpawnRefusal::NoGround, 5000));
        assert!(!ledger.refused(mob, 0, SpawnRefusal::NoPlayers, 5001));
        ledger.spawned(mob, 0);
        let report = ledger.report(mob, &"demo:wolf".parse().unwrap(), 0);
        assert_eq!((report.spawned, report.refused), (1, 4));
        assert_eq!(report.last, None);
    }
}
