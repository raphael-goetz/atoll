//! The figures on the site and their sources.

// docs/architecture/benchmarks.md — Results, hardware and system.
// docs/architecture/performance.md — Atoll against Paper and Velocity, Machine.
pub(crate) const COMPARISON_DATE: &str = "26 December 2026";
pub(crate) const PROCESSOR: &str = "5900X";
pub(crate) const AVAILABLE_MEMORY: &str = "23.5 GiB";

// docs/architecture/performance.md — Atoll against Paper and Velocity.
// Rounded totals include each proxy and both of its servers.
pub(crate) const COMPARISON_BOTS: u16 = 100;
pub(crate) const ATOLL_MS: f64 = 8.9;
pub(crate) const PAPER_MS: f64 = 21.3;
pub(crate) const FEWER_BOTS: u16 = 20;
pub(crate) const FEWER_ATOLL_MS: f64 = 9.2;
pub(crate) const FEWER_PAPER_MS: f64 = 14.8;
pub(crate) const UNREAD_PERCENT: (u8, u8) = (26, 30);
pub(crate) const VIEW_DISTANCE: u8 = 4;

// docs/architecture/performance.md — Paper comparison, Versions and settings.
pub(crate) const PAPER_BUILD: &str = "26.4.1 build 80";
pub(crate) const VELOCITY_VERSION: &str = "4.4.1";
pub(crate) const JAVA_RUNTIME: &str = "25.0.5.1+2";
pub(crate) const WARMUP_SECONDS: u16 = 90;
pub(crate) const WINDOW_SECONDS: u16 = 60;

// docs/architecture/benchmarks.md — Every run, Comparison.
pub(crate) const COMPARISON_THREADS: &str = "eight";

// docs/architecture/performance.md — The same network on two CPU threads.
// The most bots that every server of a side carried at full speed, and the
// memory with the smaller number. Paper had its smallest tested heaps.
pub(crate) const SMALL_DATE: &str = "30 and 31 December 2026";
pub(crate) const SMALL_THREADS: &str = "two";
pub(crate) const SMALL_STEPS: [u16; 3] = [100, 150, 200];
pub(crate) const ATOLL_BOTS: u16 = 200;
pub(crate) const PAPER_BOTS: u16 = 100;
pub(crate) const SMALL_ATOLL_GIB: f64 = 0.6;
pub(crate) const SMALL_PAPER_GIB: f64 = 3.5;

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

// docs/guide/quickstart.md — what `atoll up` prints when it is ready.
pub(crate) const READY: &str = "Atoll is ready.

  Studio     http://127.0.0.1:8080/, sign in as owner
  Minecraft  127.0.0.1:25565, with Java Edition 26.4.1

Press Ctrl-C to stop.";

#[cfg(test)]
mod tests {
    use super::*;

    const COMPARISON_BUILD: &str = "2026-12-26-comparison";
    const IDLE_BUILD: &str = "2026-12-26-retest";
    const LOAD_BUILD: &str = "2026-12-26-load";

    const PERFORMANCE: &str = include_str!("../../../docs/architecture/performance.md");
    const BENCHMARKS: &str = include_str!("../../../docs/architecture/benchmarks.md");

    #[test]
    fn published_values_still_match_the_proxied_comparison() {
        let comparison = PERFORMANCE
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
        assert!(comparison.contains(&format!("**one round**, measured on {COMPARISON_DATE}")));
        assert!(comparison.contains("All worlds are flat"));
        assert!(comparison.contains(&format!("for Atoll at `{COMPARISON_BUILD}`")));
        assert!(comparison.contains("Its bots also moved"));
        assert!(comparison.contains("its players died and came back"));
        assert!(comparison.contains("a longer warm-up can lower its numbers further"));
        assert!(comparison.contains("The least memory they could run with was not measured"));
        assert!(comparison.contains("and Velocity did not decode"));
    }

    #[test]
    fn results_that_favour_paper_match_the_comparison() {
        let comparison = PERFORMANCE
            .split_once("## Atoll against Paper and Velocity")
            .unwrap()
            .1
            .split_once("## Method")
            .unwrap()
            .0;
        let total = |setup: &str, bots: u16| -> f64 {
            comparison
                .split_once(&format!("| `{setup}` | {bots} | proxy |"))
                .unwrap()
                .1
                .split_once("| **all** | **")
                .unwrap()
                .1
                .split_once("**")
                .unwrap()
                .0
                .parse()
                .unwrap()
        };
        for (bots, atoll, paper) in [
            (FEWER_BOTS, FEWER_ATOLL_MS, FEWER_PAPER_MS),
            (COMPARISON_BOTS, ATOLL_MS, PAPER_MS),
        ] {
            assert_eq!(
                format!("{:.1}", total("atoll-proxy", bots)),
                atoll.to_string()
            );
            assert_eq!(format!("{:.1}", total("velocity", bots)), paper.to_string());
        }
        let prose = comparison.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(prose.contains(&format!(
            "With {FEWER_BOTS} bots Paper's ticks were shorter on every server"
        )));
        assert!(prose.contains("and in the lobby, Paper's in the arena"));
        assert!(prose.contains("Between 25.8 and 30.2 % of the packets from Paper and Velocity"));
        assert_eq!(UNREAD_PERCENT, (26, 30));
        assert!(BENCHMARKS.contains("under WSL 2"));
    }

    #[test]
    fn the_bots_two_threads_carry_match_the_measured_rounds() {
        let section = PERFORMANCE
            .split_once("## The same network on two CPU threads")
            .unwrap()
            .1
            .split_once("\n## ")
            .unwrap()
            .0;
        let row = |setup: &str, bots: u16| {
            let prefix = format!("| {setup} | {bots} |");
            section
                .lines()
                .find(|line| line.starts_with(&prefix))
                .unwrap()
                .split('|')
                .map(str::trim)
                .collect::<Vec<_>>()
        };
        let gib = |cell: &str| {
            let least = cell.split('–').next().unwrap().replace(',', "");
            format!("{:.1}", least.parse::<f64>().unwrap() / 1024.0)
        };
        let [few, more, most] = SMALL_STEPS;
        assert_eq!((few, most), (PAPER_BOTS, ATOLL_BOTS));
        assert_eq!(row("`atoll-proxy`", ATOLL_BOTS)[7], "20.0");
        for heap in ["`velocity`, 2 GB heaps", "`velocity`, 1 GB heaps"] {
            assert!(row(heap, PAPER_BOTS)[7].ends_with("20.0"));
            assert_eq!(row(heap, most)[5], "too slow");
        }
        assert_eq!(row("`velocity`, 2 GB heaps", more)[5], "too slow");
        assert_eq!(
            gib(row("`atoll-proxy`", few)[6]),
            SMALL_ATOLL_GIB.to_string()
        );
        assert_eq!(
            gib(row("`velocity`, 1 GB heaps", few)[6]),
            SMALL_PAPER_GIB.to_string()
        );
        let prose = section.split_whitespace().collect::<Vec<_>>().join(" ");
        for wording in [
            format!("Measured on {SMALL_DATE}"),
            format!("shared one processor core with {SMALL_THREADS} threads"),
            format!("More than {ATOLL_BOTS} bots were not tried"),
            "Less was not tried".to_owned(),
            "On a small VPS both sides reach their limits earlier".to_owned(),
        ] {
            assert!(prose.contains(&wording), "{wording}");
        }
    }

    #[test]
    fn comparison_names_the_measured_versions_and_different_settings() {
        let settings = PERFORMANCE
            .split_once("## Paper comparison")
            .unwrap()
            .1
            .split_once("## Analysis from the laptop")
            .unwrap()
            .0;
        for wording in [
            format!("Paper {PAPER_BUILD} (ALPHA channel"),
            format!("Velocity {VELOCITY_VERSION},"),
            format!("{JAVA_RUNTIME} for Linux"),
            format!("warms up for {WARMUP_SECONDS} seconds and is measured for {WINDOW_SECONDS}"),
        ] {
            assert!(settings.contains(&wording), "{wording}");
        }
        for wording in [
            "The two servers behind Velocity mirror the `atoll-proxy` scenario",
            "A higher level costs Velocity more CPU",
            "Normal, because there is no setting",
            "`peaceful`, so no hostile mobs",
            "A fixed heap, touched at the start",
        ] {
            assert!(settings.contains(wording), "{wording}");
        }
    }

    #[test]
    fn all_tests_used_the_same_desktop_but_different_atoll_builds() {
        let results = BENCHMARKS.split_once("### Server distros").unwrap().0;
        assert!(results.contains(&format!("Measured on {COMPARISON_DATE}")));
        assert!(results.contains(&format!(" {PROCESSOR}, 12 cores")));
        assert!(results.contains(&format!("{AVAILABLE_MEMORY} available to the system")));
        assert!(results.contains("This is a desktop processor, not a rented server"));
        assert!(results.contains(&format!("The network on one host is `{LOAD_BUILD}`")));
        assert!(BENCHMARKS.contains(&format!(
            "comparison gives both sides {COMPARISON_THREADS} CPUs"
        )));
        assert!(BENCHMARKS.contains("on the same machine, on other CPUs"));
        assert!(BENCHMARKS.contains("the sum is an upper bound"));
        assert!(BENCHMARKS.contains("Studio has a placeholder bundle, and nobody opens it"));
    }

    #[test]
    fn idle_and_loaded_measurements_have_different_boundaries() {
        let (results, network) = BENCHMARKS.split_once("### The network").unwrap();
        assert!(results.contains(&format!(
            "{IDLE_MIB} MiB after {IDLE_TIME} without a game server at `{IDLE_BUILD}`"
        )));
        let (network, later) = network.split_once("#### Thirty minutes").unwrap();
        assert!(later.contains(&format!("| 2 minutes, `{LOAD_BUILD}` |")));
        assert!(network.contains("other work ran on the machine"));
        assert!(network.contains("in survival they stand"));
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
    fn terminal_sample_and_client_match_the_quickstart() {
        let pin = include_str!("../../../docs/adr/0003-minecraft-versions.md");
        assert!(pin.contains(&format!("| {JAVA} |")));
        let guide = include_str!("../../../docs/guide/quickstart.md");
        assert!(READY.contains(&format!("with Java Edition {JAVA}\n")));
        let guide = guide.replace("\n   ", "\n");
        assert!(guide.contains(READY));
        let friends = include_str!("../../../docs/guide/friends.md");
        assert!(guide.contains("](friends.md)"));
        assert!(friends.contains("./atoll up --friends"));
        assert!(friends.contains("cargo run --locked -p atoll -- up --friends"));
    }
}
