//! The `distros` suite: one scenario per server profile with a load that fits it.
//!
//! Every scenario keeps the profile's own view distance, workers and
//! capabilities. Only the terrain is replaced where today's bots could not
//! stand or walk otherwise, see [`Terrain`].

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use atoll_pumpkin::{Engine, EngineConfig, SaveOutcome, WorldKind};

/// Raise this when a scenario's load or terrain changes. Runs of different
/// versions are not comparable, so the committed baseline needs a new run.
pub(crate) const VERSION: u32 = 2;

/// Scenarios of `--suite distros` in the order each round runs them.
pub(crate) const DISTROS: [&str; 7] = [
    "lobby",
    "arena",
    "build",
    "survival",
    "survival-terrain",
    "dev",
    "atoll-proxy",
];

/// Scenarios of `--suite figures`: the same lobby with and without figures.
pub(crate) const FIGURES: [&str; 2] = ["figures", "figures-none"];

/// Animated figures in a scenario, or `None` where they are not the subject.
pub(crate) fn figures(scenario: &str) -> Option<usize> {
    match scenario {
        "figures" => Some(crate::figures::FIGURES),
        "figures-none" => Some(0),
        _ => None,
    }
}

/// Arena grid of the suite. It is sized for the largest bot count, so the
/// first 20 bots stand at the same places whether or not 80 more follow.
pub(crate) const GRID_BOTS: usize = 100;

/// Feet height on the superflat preset: bedrock at -64, grass at -61.
pub(crate) const FEET: i32 = -60;

/// Chunks around the origin in the published floor. The widest bot route plus
/// the lobby's and arena's view distance of 6 stays inside.
const FLOOR_RADIUS: i32 = 10;

/// What the bots stand on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Terrain {
    /// The profile's own world.
    Profile,
    /// A published superflat map, served read-only like any lobby or arena map.
    /// The bare void profiles have no floor, so walking bots would float.
    Floor,
    /// The superflat preset instead of the profile's generated hills, which
    /// bots cannot walk over because they do not read terrain.
    Flat,
}

/// One server profile under a fitting load.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Profile {
    pub(crate) distro: &'static str,
    pub(crate) terrain: Terrain,
    pub(crate) mix: &'static str,
    pub(crate) chat_every: f64,
    /// Bots are server operators, as developers on their own server are.
    pub(crate) operators: bool,
    /// Largest step this scenario runs. Larger requested counts are skipped.
    pub(crate) max_bots: usize,
}

/// Feet height of a scenario's world, or `None` for the generated hills.
pub(crate) fn ground(scenario: &str) -> Option<f64> {
    (scenario != "survival-terrain").then_some(f64::from(FEET))
}

/// The profile behind a scenario name, or `None` for the other topologies.
pub(crate) fn profile(scenario: &str) -> Option<Profile> {
    let base = Profile {
        distro: "lobby",
        terrain: Terrain::Floor,
        mix: "walk=35,sprint=15,jump=15,idle=35",
        chat_every: 30.0,
        operators: false,
        max_bots: usize::MAX,
    };
    Some(match scenario {
        // A hub: strolling, jumping and standing around, no combat.
        "lobby" => base,
        // The same players around the figures, and without them.
        "figures" | "figures-none" => Profile {
            max_bots: GRID_BOTS,
            ..base
        },
        // A match: mostly fighting at arm's length.
        "arena" => Profile {
            distro: "arena",
            mix: "fight=60,sprint=15,jump=15,walk=10",
            chat_every: 60.0,
            ..base
        },
        // A standalone build server admits spectators only: visitors fly.
        "build" => Profile {
            distro: "build",
            terrain: Terrain::Profile,
            mix: "fly=70,idle=30",
            ..base
        },
        "survival" => Profile {
            distro: "survival",
            terrain: Terrain::Flat,
            mix: "walk=30,sprint=15,jump=15,fight=20,idle=20",
            ..base
        },
        // The generated world: only joining and standing is honest today.
        "survival-terrain" => Profile {
            distro: "survival",
            terrain: Terrain::Profile,
            mix: "idle=100",
            max_bots: 20,
            ..base
        },
        // Creative sandbox: half of the players place and break blocks.
        "dev" => Profile {
            distro: "dev",
            terrain: Terrain::Profile,
            mix: "build=50,walk=20,sprint=10,jump=10,idle=10",
            operators: true,
            ..base
        },
        _ => return None,
    })
}

impl Profile {
    /// The profile's own view distance in chunks.
    pub(crate) fn view_distance(&self) -> Result<u8> {
        let distro: atoll_pumpkin::Distro = self.distro.parse().map_err(anyhow::Error::msg)?;
        Ok(distro.settings().view_distance)
    }

    /// Extra `[server]` settings for this scenario.
    pub(crate) fn config(&self, floor: Option<&Path>) -> Result<String> {
        Ok(match self.terrain {
            Terrain::Profile => String::new(),
            Terrain::Flat => "world = \"flat\"\n".into(),
            Terrain::Floor => {
                let source = floor
                    .context("this scenario needs the published floor")?
                    .to_str()
                    .context("the work directory path is not UTF-8")?;
                // Literal TOML strings keep backslashes, but cannot hold a quote.
                if source.contains('\'') {
                    bail!("the work directory path contains a quote");
                }
                // Top-level keys come before the first table.
                let place = if self.distro == "lobby" {
                    format!("[server.lobby]\nspawn = [0, {FEET}, 0]\n")
                } else {
                    "world = \"flat\"\n".into()
                };
                format!("{place}[server.storage]\nsource = '{source}'\n")
            }
        })
    }
}

/// Generate a lit superflat map once and publish it as a checkpoint, the form
/// a lobby or arena serves from. Runs in the driver, before anything is measured.
pub(crate) async fn publish_floor(dir: &Path, port: u16) -> Result<PathBuf> {
    let engine = Engine::start(EngineConfig {
        data_dir: dir.to_owned(),
        port,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Default::default()
    })
    .await
    .context("starting the map publisher")?;
    for z in -FLOOR_RADIUS..=FLOOR_RADIUS {
        for x in -FLOOR_RADIUS..=FLOOR_RADIUS {
            engine.load_chunk(x, z, true).await?;
        }
    }
    let SaveOutcome::Saved { digest, .. } = engine.drain(Duration::ZERO).await? else {
        bail!("the publisher saved no map");
    };
    Ok(dir.join("world/.atoll/checkpoints").join(digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_distro_has_a_scenario_and_a_valid_mix() -> Result<()> {
        for distro in ["lobby", "arena", "build", "survival", "dev"] {
            let profile = profile(distro).context("missing scenario")?;
            assert_eq!(profile.distro, distro);
            crate::parse_mix(profile.mix)?;
            distro
                .parse::<atoll_pumpkin::Distro>()
                .map_err(anyhow::Error::msg)?;
        }
        assert!(
            DISTROS
                .iter()
                .all(|name| profile(name).is_some() || *name == "atoll-proxy")
        );
        assert!(profile("paper").is_none());
        let distances: Vec<u8> = ["lobby", "arena", "build", "survival", "dev"]
            .into_iter()
            .filter_map(profile)
            .map(|profile| profile.view_distance())
            .collect::<Result<_>>()?;
        assert_eq!(distances, [6, 6, 10, 8, 6]);
        Ok(())
    }

    #[test]
    fn a_floor_is_configured_before_the_first_table() -> Result<()> {
        let arena = profile("arena").context("arena")?;
        assert!(arena.config(None).is_err());
        let text = arena.config(Some(Path::new("/maps/floor")))?;
        assert_eq!(
            text,
            "world = \"flat\"\n[server.storage]\nsource = '/maps/floor'\n"
        );
        let lobby = profile("lobby").context("lobby")?;
        assert!(
            lobby
                .config(Some(Path::new("/maps/floor")))?
                .contains("spawn = [0, -60, 0]")
        );
        Ok(())
    }
}
