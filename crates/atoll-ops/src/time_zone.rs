//! The time zone of a network. Everything that starts over every day or
//! every week does so at midnight there.

use atoll_control::{
    Boundary,
    calendar::{Calendar, set_time_zone, time_zones},
};
use atoll_part::Pace;
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    calendar::{SetTimeZone, TimeZoneSaved, TimeZoneView},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices,
};

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    match crate::control::boundary(ctx)? {
        Boundary::Network(id) => Ok(id),
        _ => Err(ApiError::new(
            ErrorCode::Forbidden,
            "Choose a network to see its time zone",
        )),
    }
}

fn load(tx: &impl ReadTransaction, network: NetworkId) -> Result<(String, Timestamp), ApiError> {
    let calendar = Calendar::read(tx, network)?;
    let today = calendar.period(Pace::Day)?;
    let next_day = today.map_or(calendar.now(), |day| day.ends);
    Ok((calendar.zone().to_owned(), next_day))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

struct Get;
struct Set;

impl Operation for Get {
    type Input = Empty;
    type Output = TimeZoneView;
    const NAME: &'static str = "network.time_zone.get";
    const SUMMARY: &'static str = "Show in which time zone a new day begins";
    const DESCRIPTION: &'static str = "Read the time zone of this network, the moment of its next midnight and the names to choose from. Quests and other content that starts over every day or every week go by it.";
    const CAPABILITY: &'static str = "network.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<TimeZoneView, ApiError> {
        let id = network(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let (zone, next_day) = store.read(|tx| Ok(load(tx, id)?))?;
        Ok(TimeZoneView {
            zone,
            next_day,
            choices: time_zones().collect(),
        })
    }
}

impl Operation for Set {
    type Input = SetTimeZone;
    type Output = TimeZoneSaved;
    const NAME: &'static str = "network.time_zone.set";
    const SUMMARY: &'static str = "Choose in which time zone a new day begins";
    const DESCRIPTION: &'static str = "Content that starts over every day or every week does so at midnight in this time zone, with weeks from Monday. What a player has already taken up keeps the end that it had.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Set {
    fn preview(
        &self,
        ctx: &Context,
        input: &SetTimeZone,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let id = network(ctx)?;
        let (before, _) = load(tx, id)?;
        Ok(Preview {
            observed: json!(before),
            impact: Impact {
                resources: vec![id.to_string()],
                changes: json!({"before": before, "zone": input.zone}),
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: SetTimeZone,
        tx: &mut WriteTx,
    ) -> Result<TimeZoneSaved, ApiError> {
        let id = network(ctx)?;
        set_time_zone(tx, id, &input.zone)?;
        let (zone, next_day) = load(tx, id)?;
        Ok(TimeZoneSaved { zone, next_day })
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
    registry.register_mutation(Set)
}
