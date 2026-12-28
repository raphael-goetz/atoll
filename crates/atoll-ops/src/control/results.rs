//! Results of game rounds. They name everybody who played, so a reader who
//! may not act on people sees them without the ones staff have hidden.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_control::{
    ConcealedPlayer, GameBest, GameRecord, ListGameBests, ListGameResults, Query, StoredResult,
};
use atoll_types::{ApiError, NetworkId};

use super::boundary;
use crate::{
    Context, Operation, ReadOperation, RegistrationError, Registry, Risk, WriteServices,
    scan::scan,
    social::{self, PlayerReferences},
};

struct Results;
struct Bests;

impl Operation for Results {
    type Input = ListGameResults;
    type Output = Vec<StoredResult>;
    const NAME: &'static str = "game.results.list";
    const CAPABILITY: &'static str = "players.read";
    const SUMMARY: &'static str =
        "List durable game round results, winners, placements and statistic changes, newest first";
    const DESCRIPTION: &'static str = "List durable game round results, winners, placements and statistic changes, newest first. Hidden people are left out and counted in concealed, unless you hold a grant to act on people.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl Operation for Bests {
    type Input = ListGameBests;
    type Output = Vec<GameBest>;
    const NAME: &'static str = "game.results.best";
    const CAPABILITY: &'static str = "players.read";
    const SUMMARY: &'static str = "Each player's best round total of one game statistic, such as a fastest run time, from durable round results";
    const DESCRIPTION: &'static str = "Each player's best round total of one game statistic, such as a fastest run time, from durable round results. Hidden people are left out, unless you hold a grant to act on people.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

/// Finds hidden people. None for a reader who may act on them, and on a host
/// without a directory, where nobody can be hidden.
struct Hidden(Option<Arc<dyn PlayerReferences>>);

impl Hidden {
    fn from_reader(ctx: &Context) -> Self {
        let directory = ctx.service::<Arc<dyn PlayerReferences>>().ok();
        Self(directory.filter(|_| !social::acts(ctx)).cloned())
    }

    fn among(
        &self,
        network: NetworkId,
        people: BTreeSet<String>,
    ) -> Result<BTreeMap<String, ConcealedPlayer>, ApiError> {
        match &self.0 {
            Some(directory) if !people.is_empty() => directory.concealed(network, &people),
            _ => Ok(BTreeMap::new()),
        }
    }
}

impl ReadOperation for Results {
    async fn execute(
        &self,
        ctx: &Context,
        input: ListGameResults,
    ) -> Result<Vec<StoredResult>, ApiError> {
        let scope = boundary(ctx)?;
        let hidden = Hidden::from_reader(ctx);
        let store = ctx.service::<WriteServices>()?.store.clone();
        scan(store, move |tx, _| {
            let mut rows = input.query(tx, scope)?;
            let people = rows
                .iter()
                .flat_map(|row| GameRecord::people(&row.record))
                .collect();
            let hidden = hidden.among(input.network_id, people)?;
            if !hidden.is_empty() {
                for row in &mut rows {
                    row.concealed = row.record.conceal(&hidden);
                }
            }
            Ok(rows)
        })
        .await
    }
}

impl ReadOperation for Bests {
    async fn execute(
        &self,
        ctx: &Context,
        input: ListGameBests,
    ) -> Result<Vec<GameBest>, ApiError> {
        let scope = boundary(ctx)?;
        let hidden = Hidden::from_reader(ctx);
        let store = ctx.service::<WriteServices>()?.store.clone();
        scan(store, move |tx, _| {
            let mut rows = input.ranking(tx, scope)?;
            let people = rows.iter().map(|row| row.player.clone()).collect();
            let hidden = hidden.among(input.network_id, people)?;
            rows.retain(|row| !hidden.contains_key(&row.player));
            rows.truncate(ListGameBests::LIMIT);
            Ok(rows)
        })
        .await
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Results)?;
    registry.register_read(Bests)
}
