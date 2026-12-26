//! Development HUD and map geometry at the normal monitor cadence.

use atoll_control::RuntimeReport;
use atoll_node::ArenaMap;
use atoll_pumpkin::{DebugRegion, RunningEngine};
use atoll_world::RegionShape;

use crate::games::MatchGames;

pub(super) fn render(
    engine: &RunningEngine,
    report: &RuntimeReport,
    map: Option<&ArenaMap>,
    games: Option<&MatchGames>,
) {
    if !engine.debug_active() {
        return;
    }
    let regions: Vec<_> = map
        .into_iter()
        .flat_map(|map| map.regions.values())
        .take(128)
        .map(|region| {
            let dimension = &region.dimension;
            match &region.shape {
                RegionShape::Cuboid { bounds } => DebugRegion::Cuboid {
                    dimension,
                    min: bounds.min,
                    max: bounds.max,
                },
                RegionShape::Polygon {
                    vertices,
                    min_y,
                    max_y,
                } => DebugRegion::Polygon {
                    dimension,
                    vertices,
                    min_y: *min_y,
                    max_y: *max_y,
                },
            }
        })
        .collect();
    engine.render_debug(
        |slot| {
            // A busy guest can temporarily hold the match lock. Never label
            // its viewer with the new default while the old round drains.
            let pinned = slot
                .zip(games)
                .map(|(id, games)| games.match_build(id).unwrap_or_else(|| "?".into()));
            action_bar(report, pinned.as_deref())
        },
        &regions,
    );
}

fn action_bar(report: &RuntimeReport, build: Option<&str>) -> String {
    let metrics = &report.metrics;
    let rss = if metrics.rss_bytes == 0 {
        "RSS ?".into()
    } else {
        format!("{} MiB", metrics.rss_bytes / (1024 * 1024))
    };
    // Use the random suffix of a release ULID, and the digest prefix a
    // developer can compare with their pushed build.
    let release = report.release.map(|id| id.to_string());
    let release = release
        .as_deref()
        .map_or("none", |id| &id[id.len().saturating_sub(8)..]);
    // A replacement may be active for new matches while this viewer's
    // match still runs the earlier build.
    let active = report.dev.as_ref().and_then(|dev| dev.build.as_deref());
    let build = build.or(active).unwrap_or("none");
    format!(
        "DEV {:.1} ms | {} entities | {} chunks | {rss} | release {release} | game {build:.8}",
        metrics.tick_ns as f64 / 1e6,
        metrics.entities,
        metrics.loaded_chunks,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_bar_includes_live_metrics_and_revisions() -> Result<(), atoll_types::ParseIdError> {
        let mut report = RuntimeReport::default();
        report.metrics.tick_ns = 11_250_000;
        report.metrics.entities = 15;
        report.metrics.loaded_chunks = 289;
        report.metrics.rss_bytes = 180 * 1024 * 1024;
        report.release = Some("rel_01ARZ3NDEKTSV4RRFFQ69G5FAV".parse()?);
        report.dev = Some(atoll_control::DevReport {
            build: Some("0123456789abcdef".into()),
            ..Default::default()
        });
        let bar = action_bar(&report, Some("abcdef01234567"));
        assert!(bar.starts_with("DEV 11."));
        assert!(bar.contains("15 entities | 289 chunks | 180 MiB"));
        assert!(bar.ends_with("release Q69G5FAV | game abcdef01"));
        assert!(action_bar(&report, None).ends_with("game 01234567"));
        assert!(action_bar(&report, Some("?")).ends_with("game ?"));
        assert!(action_bar(&RuntimeReport::default(), None).ends_with("release none | game none"));
        Ok(())
    }
}
