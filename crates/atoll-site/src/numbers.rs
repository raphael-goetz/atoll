//! The tests behind the landing page. Keep limitations ahead of the results.

use dioxus::prelude::*;

use crate::facts::*;

pub(crate) fn numbers() -> Element {
    let memory = memory_gib();
    let (unread_low, unread_high) = UNREAD_PERCENT;
    let [few, more, most] = SMALL_STEPS;
    rsx! {
        main { class: "wrap methods", id: "main", tabindex: "-1",
            h1 { "How we measured" }
            p { class: "limits",
                "Short bot tests can’t predict your bill or how many people a rented server can handle. We didn’t test the minimum memory Paper needs."
            }
            p {
                "Unless the table says otherwise, we measured each result once on {COMPARISON_DATE}. All tests ran on a desktop computer with a Ryzen 9 {PROCESSOR} processor and {AVAILABLE_MEMORY} of memory available. The bots ran on separate CPU threads."
            }
            table { aria_label: "Atoll test setups and results",
                thead { tr {
                    th { scope: "col", "Test" }
                    th { scope: "col", "What ran" }
                    th { scope: "col", "Result" }
                } }
                tbody {
                    tr {
                        th { scope: "row", "{COMPARISON_BOTS} bots" }
                        td {
                            "Each side had {COMPARISON_THREADS} CPU threads for a proxy, lobby and arena. Both used flat worlds with view and simulation distance {VIEW_DISTANCE}. We timed {WINDOW_SECONDS} seconds after a {WARMUP_SECONDS}-second warm-up."
                        }
                        td {
                            "CPU time per bot per second"
                            strong { "Atoll {ATOLL_MS} ms" }
                            strong { "Paper with Velocity {PAPER_MS} ms" }
                        }
                    }
                    tr {
                        th { scope: "row", "{few}, {more} and {most} bots" }
                        td {
                            "The same proxy, lobby and arena shared {SMALL_THREADS} CPU threads. We measured two or three rounds with each number of bots on {SMALL_DATE}. Too slow means fewer than 19.5 of 20 ticks per second."
                        }
                        td {
                            strong { "Atoll ran {ATOLL_BOTS} bots at full speed" }
                            strong { "Paper with Velocity ran {PAPER_BOTS}" }
                            "It was too slow with {more} and almost stood still with {most}."
                        }
                    }
                    tr {
                        th { scope: "row", "{PLAYERS} and {MORE_PLAYERS} bots" }
                        td {
                            "A lobby, {ARENAS}, survival and the services that run them shared {THREAD_LIMIT} CPU threads. Bots stood still in survival. We measured each step for {LOAD_TIME}."
                        }
                        td {
                            strong { "{PLAYERS} bots used {CPU_THREADS} CPU threads and {memory} GiB." }
                            "All {MORE_PLAYERS} bots connected in the larger test."
                        }
                    }
                    tr {
                        th { scope: "row", "At rest" }
                        td {
                            "We counted everything Atoll runs before the first game server: Studio, the proxy, the waiting room and the services behind them. The computer was doing other work."
                        }
                        td { strong { "{IDLE_MIB} MiB after {IDLE_TIME}" } }
                    }
                }
            }
            p {
                "With {FEWER_BOTS} bots the gap was smaller: {FEWER_ATOLL_MS} ms for Atoll and {FEWER_PAPER_MS} ms for Paper with Velocity. Paper then needed less time per tick on every server, and with {COMPARISON_BOTS} bots still in the arena. A tick is one step of the game, 20 per second."
            }
            p {
                "Paper {PAPER_BUILD} was an alpha version. We used Velocity {VELOCITY_VERSION} and Java {JAVA_RUNTIME}. Paper ran on Peaceful and Atoll on Normal. Atoll bots moved more often and respawned. Velocity compressed traffic more heavily, which costs CPU time. Bots couldn’t read {unread_low} to {unread_high} % of the packets from Paper and Velocity. A longer warm-up could lower Java’s CPU use."
            }
            p {
                "We gave Java a fixed amount of memory at the start, so memory is no comparison. Memory totals can count the same memory more than once. All tests ran on Linux inside Windows (WSL 2). Studio was a placeholder, and nobody opened it."
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.site .methods { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:28px 80px }
.methods :is(h1,table) { grid-column:1/-1 }
.site .methods .limits { font:var(--type-lead); color:var(--text) }
.methods :is(strong,tbody th) { color:var(--text) }
.methods p:last-child { grid-column:1 }
.methods table { margin-block:1.5rem; border-collapse:collapse; text-align:start; font-variant-numeric:tabular-nums }
.methods :is(th,td) { text-align:start; padding-block:.875rem; vertical-align:top; border-bottom:1px solid var(--border) }
.methods :is(th,td):not(:last-child) { padding-inline-end:1.5rem }
.methods thead th { font:var(--type-label); letter-spacing:var(--tracking-label); color:var(--muted) }
.methods thead th:first-child { width:20% }
.methods thead th:last-child { width:27% }
.methods td strong { display:block }
@media (width < 48rem) {
  .site .methods { grid-template-columns:minmax(0,1fr) }
  .methods thead { position:absolute; clip-path:inset(50%); width:1px; height:1px; overflow:hidden }
  .methods tbody tr { display:grid; gap:.625rem; padding-block:1.25rem; border-block:1px solid var(--border) }
  .methods tbody tr+tr { border-top:0 }
  .methods tbody tr :is(th,td) { padding:0; border:0 }
  .methods tbody th { display:flex; flex-wrap:wrap; justify-content:space-between; gap:.25rem 1rem }
}
@media print {
  .site .methods { padding-block:0 }
  .site .methods :is(table,p) { font-size:10pt }
  .methods tr { break-inside:avoid }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_lead_the_single_table_with_each_result() {
        let html = dioxus::ssr::render_element(numbers());
        assert_eq!(html.matches("<table").count(), 1);
        let (intro, table) = html.split_once("<table").unwrap();
        assert!(intro.contains("can’t predict your bill"));
        assert!(intro.contains(COMPARISON_DATE) && intro.contains("once"));
        let rows: Vec<_> = table.split("<tr>").skip(2).collect();
        assert_eq!(rows.len(), 4);
        assert!(rows[0].contains(&format!("{ATOLL_MS} ms")));
        assert!(rows[0].contains(&format!("{PAPER_MS} ms")));
        assert!(rows[1].contains(&format!("Atoll ran {ATOLL_BOTS} bots at full speed")));
        assert!(rows[1].contains(&format!("Paper with Velocity ran {PAPER_BOTS}<")));
        assert!(rows[1].contains(SMALL_DATE));
        assert!(rows[2].contains(&format!(
            "{CPU_THREADS} CPU threads and {} GiB",
            memory_gib()
        )));
        assert!(rows[3].contains(&format!("{IDLE_MIB} MiB after {IDLE_TIME}")));
        assert!(html.contains(&format!("Paper {PAPER_BUILD} was an alpha version")));
        for limit in [
            format!("{FEWER_ATOLL_MS} ms for Atoll and {FEWER_PAPER_MS} ms for Paper"),
            "Paper then needed less time per tick on every server".to_owned(),
            "couldn’t read 26 to 30 % of the packets".to_owned(),
            "(WSL 2)".to_owned(),
        ] {
            assert!(html.contains(&limit), "{limit}");
        }
    }
}
