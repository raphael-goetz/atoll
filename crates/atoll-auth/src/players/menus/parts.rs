//! Translate a reviewed click binding into one authenticated network event.
//! The node only identifies a slot. The action and addressed entry come from
//! the release that the server acknowledged, including on a live reload.

use std::{sync::Arc, time::Instant};

use atoll_control::{
    ClickOutcome, MenuClick,
    settlement::{
        Pins, Trigger,
        interaction::{Interaction, Interactions},
    },
};
use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{Action, HOLOGRAM, MAP, NPC, REWARD},
};
use atoll_ops::control::NODE_ASSIGNMENTS;
use atoll_store::{ReadTransaction, View, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, ReleaseId, players::PlayerRef};
use serde_json::{Value, json};

use super::{
    Authenticator, LIVE, Offers, PROFILES, Presence, Subject, Task, Visit, forbidden, on_visit,
    released_entry, rewards::Claim,
};

#[derive(Debug)]
pub(super) struct Binding {
    /// Whose place the click takes.
    pub(super) part: String,
    visit: Visit,
    pins: Pins,
    event: Trigger,
    claim: Option<Claim>,
}

pub(super) fn binding(
    cms: &Kraken,
    offers: &Offers,
    manifest: &ReleaseManifest,
    click: &MenuClick,
    visit: Visit,
    action: Action,
) -> Result<Option<Task>, ApiError> {
    let release = manifest.release;
    if click.release != Some(release) {
        return Ok(None);
    }
    let (family, entry, action, place, claim) = match action {
        Action::Interact {
            family,
            entry,
            action,
            place,
        } => (family, entry, action, place, None),
        Action::GiveReward { reward } => {
            let Some(claim) = Claim::load(cms, manifest, reward)? else {
                return Ok(None);
            };
            (
                REWARD.into(),
                reward,
                "give_reward".into(),
                None,
                Some(claim),
            )
        }
        _ => return Ok(None),
    };
    let Some(root) = manifest
        .content
        .get(&entry)
        .filter(|row| row.schema == family && !row.tombstone)
    else {
        return Ok(None);
    };
    let mut body = json!({"action":action,"entry":entry});
    if let Some(place) = place {
        // A window can be opened from anywhere. Only the figure or one of
        // its replies can attest to a place. Never use a free-form map name.
        let clicked = click.menu.and_then(|id| manifest.content.get(&id));
        if !clicked.is_some_and(|row| matches!(row.schema.as_str(), NPC | HOLOGRAM))
            || !root.dependencies.iter().any(|edge| edge.id == place)
        {
            return Ok(None);
        }
        let Some(world) = visit.map else {
            return Ok(None);
        };
        let Some(spot) = manifest.content.get(&place).filter(|row| !row.tombstone) else {
            return Ok(None);
        };
        let mut maps = spot.dependencies.iter().filter(|edge| edge.schema == MAP);
        let Some(map) = maps.next().map(|edge| edge.id) else {
            return Ok(None);
        };
        if maps.any(|edge| edge.id != map)
            || released_entry(cms, manifest, map, MAP)?
                .is_none_or(|payload| payload["manifest"] != json!(world))
        {
            return Ok(None);
        }
        body["map"] = json!(map);
        body["place"] = json!(place);
    }
    let pins = Pins {
        release,
        root: root.reference(),
        family,
    };
    Ok(accepted(click, visit, offers, pins, body, claim))
}

/// The event for the recipes, from checked values only.
pub(super) fn accepted(
    click: &MenuClick,
    visit: Visit,
    offers: &Offers,
    pins: Pins,
    body: Value,
    claim: Option<Claim>,
) -> Option<Task> {
    let occurred_at = u64::try_from(click.at.into_jiff().as_millisecond()).ok()?;
    let list = || click.list.as_ref().map(|request| request.list.clone());
    let event = Trigger {
        id: format!(
            "click/{}/{}/{}",
            click.instance_id, click.generation, click.sequence
        ),
        kind: "atoll.interaction.accepted".into(),
        version: 1,
        source: click.menu.map(|id| id.to_string()).or_else(list)?,
        occurred_at,
        body,
        // The catalogue defines no separate click proof. The verified visit
        // stays with the host and is checked in the settlement transaction.
        proof: None,
    };
    // The part of the clicked entry does the work, or most of it. A type
    // without a part stands for itself.
    let mut parts = offers.installed.parts.iter();
    let owner = parts.find(|(_, part)| part.exports.contains_key(&pins.family));
    Some(Task::Interact(Arc::new(Binding {
        part: owner.map_or(&pins.family, |(id, _)| id).clone(),
        visit,
        pins,
        event,
        claim,
    })))
}

impl Visit {
    /// Test the node credential, assignment and authenticated visit again
    /// after guest execution. A return to the same server is a new visit.
    pub(super) fn recheck(
        &self,
        tx: &WriteTx,
        network: NetworkId,
        release: ReleaseId,
        click: &MenuClick,
        player: PlayerRef,
    ) -> Result<(), ApiError> {
        if !self
            .principal
            .allows_in(NODE_ASSIGNMENTS, &View::Writer(tx))
        {
            return Err(forbidden());
        }
        let (running, _) = atoll_control::live_instances(tx, self.scope, network, self.node)?;
        let subject = Subject {
            network,
            player: click.player,
        };
        if click.release != Some(release)
            || Instant::now() >= self.expires
            || !running.iter().any(|server| {
                server.id == click.instance_id
                    && server.generation == click.generation
                    && server.release == Some(release)
                    && server.map == self.map
            })
            || tx
                .get(LIVE, &subject)?
                .is_none_or(|live| !on_visit(&live.value, click))
            || tx
                .get(PROFILES, &subject)?
                .is_none_or(|profile| profile.value.reference != player)
        {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "This visit or menu has expired",
            ));
        }
        Ok(())
    }
}

impl Binding {
    pub(super) fn handle(
        &self,
        auth: &Authenticator,
        network: NetworkId,
        click: MenuClick,
        parts: Option<&dyn Interactions>,
    ) -> Result<ClickOutcome, ApiError> {
        let Presence::Here(player, _) = auth.presence(network, &click)? else {
            return Ok(ClickOutcome::Expired);
        };
        let release = self.pins.release;
        let visit = self.visit.clone();
        let interaction = Interaction {
            network,
            event: self.event.clone(),
            player,
            recipient: click.player,
            pins: self.pins.clone(),
            check: Arc::new(move |tx| visit.recheck(tx, network, release, &click, player)),
        };
        if let Some(claim) = &self.claim {
            return claim.settle(&auth.store, interaction);
        }
        let Some(parts) = parts else {
            return Ok(ClickOutcome::Unavailable);
        };
        parts.handle(&interaction)?;
        Ok(ClickOutcome::Done)
    }
}
