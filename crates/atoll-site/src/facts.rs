//! The owner supplies publication details here. Keep claims next to their sources.

pub(crate) const CONTACT: Option<&str> = None;
pub(crate) const REPOSITORY: Option<&str> = None;
pub(crate) const LICENCE: Option<&str> = None;
pub(crate) const SITE: Option<&str> = None;

// docs/architecture/performance.md — Atoll against Paper and Velocity.
// Rounded totals include each proxy and both of its servers.
pub(crate) const COMPARISON_BOTS: u16 = 100;
pub(crate) const ATOLL_MS: f64 = 8.9;
pub(crate) const PAPER_MS: f64 = 21.3;
pub(crate) const VIEW_DISTANCE: u8 = 4;
pub(crate) const ROUNDS: &str = "one round";

// docs/architecture/benchmarks.md — Results. Excludes all game processes.
pub(crate) const IDLE_MIB: u16 = 255;
pub(crate) const IDLE_TIME: &str = "five minutes";

// docs/architecture/benchmarks.md — The network, rows for connected bots.
// The memory row reports MiB, displayed in GiB to one decimal place.
pub(crate) const PLAYERS: u16 = 200;
pub(crate) const CPU_THREADS: f64 = 1.06;
const MEMORY_MIB: u16 = 1_666;
pub(crate) const MORE_PLAYERS: u16 = 400;
pub(crate) const THREAD_LIMIT: &str = "four";
pub(crate) const LOAD_TIME: &str = "two minutes";
pub(crate) const ARENAS: &str = "two arenas";

pub(crate) fn memory_gib() -> String {
    format!("{:.1}", f64::from(MEMORY_MIB) / 1024.0)
}

// docs/adr/0003-minecraft-versions.md — Decision.
pub(crate) const JAVA: &str = "26.4.1";

// pitch/README.md — One command starts a whole network (slide image).
// docs/guide/quickstart.md — Quickstart, steps 3–5. Plain terminal text only.
pub(crate) const STUDIO: &str = "http://127.0.0.1:8080";
pub(crate) const MINECRAFT: &str = "localhost:25565";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_values_still_match_the_proxied_comparison() {
        let comparison = include_str!("../../../docs/architecture/performance.md")
            .split_once("## Atoll against Paper and Velocity")
            .unwrap()
            .1
            .split_once("## Method")
            .unwrap()
            .0;
        assert!(comparison.contains(&format!("With {COMPARISON_BOTS} bots")));
        assert!(comparison.contains(&format!(
            "proxy it was {ATOLL_MS} for Atoll and {PAPER_MS} for Velocity"
        )));
        assert!(comparison.contains(&format!(
            "View and simulation distance {VIEW_DISTANCE} on both sides"
        )));
        assert!(comparison.contains(ROUNDS));
        assert!(comparison.contains("All worlds are flat"));
    }

    #[test]
    fn idle_and_loaded_measurements_have_different_boundaries() {
        let benchmarks = include_str!("../../../docs/architecture/benchmarks.md");
        let (results, network) = benchmarks.split_once("### The network").unwrap();
        assert!(results.contains(&format!(
            "{IDLE_MIB} MiB after {IDLE_TIME} without a game server"
        )));
        let network = network.split_once("#### Thirty minutes").unwrap().0;
        assert!(network.contains(&format!(
            "on {THREAD_LIMIT} CPU threads ran a lobby, {ARENAS}"
        )));
        assert!(network.contains(&format!("measured once, for {LOAD_TIME}")));
        let connected = |bots| {
            let prefix = format!("| {bots} | {bots} |");
            network
                .lines()
                .find(|line| line.starts_with(&prefix))
                .unwrap()
                .split('|')
                .map(str::trim)
                .collect::<Vec<_>>()
        };
        let row = connected(PLAYERS);
        assert_eq!(row[4], CPU_THREADS.to_string());
        assert_eq!(row[5].replace(',', ""), MEMORY_MIB.to_string());
        assert_eq!(connected(MORE_PLAYERS)[8], "none");
    }

    #[test]
    fn client_and_local_addresses_match_the_quickstart() {
        let pin = include_str!("../../../docs/adr/0003-minecraft-versions.md");
        assert!(pin.contains(&format!("| {JAVA} |")));
        let guide = include_str!("../../../docs/guide/quickstart.md");
        for text in [STUDIO, MINECRAFT, JAVA] {
            assert!(guide.contains(text), "{text}");
        }
    }
}
