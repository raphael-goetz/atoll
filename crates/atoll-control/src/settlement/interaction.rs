//! A menu or figure click verified by the control host. No guest or network
//! request can supply the evidence check.

use std::sync::Arc;

use atoll_store::WriteTx;
use atoll_types::{ApiError, NetworkId, PlayerId, ReleaseId, players::PlayerRef};

use super::{Pins, Trigger};
use crate::ListView;

pub use atoll_part::FIGURE as FIGURE_CLICKED;

/// Revalidate the source and visit in the writer that commits the proposal.
pub type VisitCheck = dyn Fn(&WriteTx) -> Result<(), ApiError> + Send + Sync;

/// One verified click, after resolving its slot against the server release.
#[derive(Clone)]
pub struct Interaction {
    /// Network authenticated by the node credential.
    pub network: NetworkId,
    /// Stable click identity and reviewed action.
    pub event: Trigger,
    /// Opaque subject supplied to the service.
    pub player: PlayerRef,
    /// Local recipient for a reply. Never include this in a guest input.
    pub recipient: PlayerId,
    /// Addressed entry and its reviewed graph.
    pub pins: Pins,
    /// Supplied only by the authenticated click worker.
    pub check: Arc<VisitCheck>,
}

impl Interaction {
    /// Refuse a stale visit, changed assignment or expired click.
    pub fn recheck(&self, tx: &WriteTx) -> Result<(), ApiError> {
        (self.check)(tx)
    }
}

/// A player on a server of the network who opens a list.
#[derive(Clone, Debug)]
pub struct Reading {
    /// Network authenticated by the node credential.
    pub network: NetworkId,
    /// The only player whose records may be read.
    pub player: PlayerRef,
    /// Content of that player's server. Its entries get a row.
    pub release: ReleaseId,
    /// List of an installed part.
    pub list: String,
    /// Language of the player.
    pub locale: String,
    /// Time of the request in milliseconds.
    pub at: u64,
}

/// Called on a blocking worker, outside the menu lock and the store writer.
pub trait Interactions: Send + Sync {
    /// Read the rows for one player. Nothing is written. Rows that cannot be
    /// read come back as the part's own sentence about it.
    fn read(&self, reading: &Reading) -> Result<ListView, ApiError>;

    /// Run the listeners, checking [Interaction::recheck] in every commit.
    /// Return approved message keys only after the effects are durable.
    fn handle(&self, interaction: &Interaction) -> Result<Vec<String>, ApiError>;
}
