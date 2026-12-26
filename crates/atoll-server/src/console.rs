//! Operator console lines relayed by the node monitor over the authenticated,
//! generation-fenced runtime link (`instance.console.send`). Reserved item
//! grants, menu, HUD, scene, mob, furniture and actor lines are consumed here and never reach Pumpkin's
//! text command dispatcher. Ordinary lines go to that dispatcher.

use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

use atoll_control::{CONSOLE_RETAINED, RuntimeReport};
use atoll_node::CONSOLE_CAPABILITY;
use atoll_ops::{
    furniture_live::{LAST_PAGE, page_file},
    item_delivery::{DeliveryCommand, DeliveryLog, DeliveryStatus, PREFIX, RECEIPTS},
};
use atoll_pumpkin::{RunningEngine, items::ItemError};
use atoll_types::{InstanceId, OperationId};
use serde::Serialize;
use tracing::warn;

use crate::actors::Commands;

/// Announce in every report that this runtime takes console lines.
pub(crate) fn announce(capabilities: &mut BTreeSet<String>) {
    capabilities.insert(CONSOLE_CAPABILITY.into());
}

pub(crate) struct Console {
    directory: PathBuf,
    results: VecDeque<(OperationId, DeliveryStatus)>,
    /// State of the furniture list that was written last.
    furniture: Option<u64>,
}

impl Console {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            results: VecDeque::new(),
            furniture: None,
        }
    }

    /// Write down the placed furniture for `furniture.list` if it changed.
    pub(crate) async fn list_furniture(
        &mut self,
        engine: &RunningEngine,
        assignment: (InstanceId, u64),
    ) {
        let changes = engine.furniture_changes();
        if changes.is_none() || changes == self.furniture {
            return;
        }
        let pages = crate::furniture::pages(engine, assignment);
        let directory = self.directory.clone();
        let written = tokio::task::spawn_blocking(move || {
            for (index, page) in pages.iter().enumerate() {
                write(&directory, &page_file(index), page)?;
            }
            // A shorter list must not leave pages of the longer one behind.
            for index in pages.len()..=LAST_PAGE {
                match std::fs::remove_file(directory.join(page_file(index))) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
            anyhow::Ok(())
        })
        .await;
        match written {
            Ok(Ok(())) => self.furniture = changes,
            _ => warn!("Could not write the list of furniture"),
        }
    }

    /// Run the lines received with the last report, oldest first. Item
    /// grants come first, then game lines, menu, HUD, scene, mob and furniture lines, then actor
    /// operations, then ordinary commands.
    pub(crate) async fn run(
        &mut self,
        engine: &RunningEngine,
        lines: Vec<String>,
        report: &RuntimeReport,
        assignment: (InstanceId, u64),
        actors: &mut Commands,
    ) {
        let mut changed = false;
        for line in lines {
            if line.split_whitespace().next() == Some(PREFIX) {
                let Some(command) = DeliveryCommand::parse(&line) else {
                    warn!("Rejected malformed item delivery");
                    continue;
                };
                self.deliver(engine, report, command).await;
                changed = true;
                continue;
            }
            // The line itself stays out of the log; only its output is visible.
            match crate::games::console(engine, &line).await {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "game command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            match actors
                .menu
                .handle(&line, |player| engine.player_locale(player))
            {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "menu command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            match actors.hud.handle(&line) {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "HUD command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            match crate::scenes::handle(engine, &line) {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "scene command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            match crate::mobs::handle(engine, actors.content(), &line) {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "mob command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            match crate::furniture::handle(engine, &line) {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "furniture command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            match actors.handle(&engine.actors(), &line).await {
                Ok(true) => continue,
                Err(error) => {
                    warn!(%error, "actor command rejected");
                    continue;
                }
                Ok(false) => {}
            }
            if let Err(error) = engine.run_console_command(&line).await {
                warn!(%error, "console command did not complete");
            }
        }
        if changed && self.publish(assignment).await.is_err() {
            warn!("Could not publish item delivery results");
        }
    }

    async fn deliver(
        &mut self,
        engine: &RunningEngine,
        report: &RuntimeReport,
        cmd: DeliveryCommand,
    ) {
        if self
            .results
            .iter()
            .any(|(request, _)| *request == cmd.request)
        {
            return;
        }
        let status = if !report.phase.accepting()
            || report.release != Some(cmd.release)
            || !report.capabilities.contains("items")
            || !report.capabilities.contains(&cmd.manifest.to_string())
        {
            DeliveryStatus::Rejected
        } else {
            match engine.give_item(cmd.player.0, cmd.id, cmd.count).await {
                Ok(_) => DeliveryStatus::Delivered,
                Err(ItemError::Offline) => DeliveryStatus::Offline,
                Err(ItemError::InventoryFull) => DeliveryStatus::InventoryFull,
                Err(ItemError::Unavailable) => DeliveryStatus::Unavailable,
                Err(_) => DeliveryStatus::Rejected,
            }
        };
        if self.results.len() == CONSOLE_RETAINED {
            self.results.pop_front();
        }
        self.results.push_back((cmd.request, status));
    }

    // Only opaque request IDs and outcome codes are visible to workspace readers.
    async fn publish(&self, (instance_id, generation): (InstanceId, u64)) -> anyhow::Result<()> {
        let directory = self.directory.clone();
        let log = DeliveryLog {
            instance_id,
            generation,
            results: self.results.clone(),
        };
        tokio::task::spawn_blocking(move || write(&directory, RECEIPTS, &log)).await?
    }
}

/// Replace a file that workspace readers get, so that none sees half of it.
fn write(directory: &Path, name: &str, value: &impl Serialize) -> anyhow::Result<()> {
    let file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(file.as_file(), value)?;
    file.persist(directory.join(name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use anyhow::Result;
    use atoll_content::{ContentId, ContentSet, ItemRegistry};
    use atoll_control::RuntimePhase;
    use atoll_store::BlobId;
    use atoll_testkit::{Bot, BotOptions, run_scenario};
    use atoll_types::{PlayerId, ReleaseId};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn grants_check_the_engine_pin_and_return_generation_scoped_results() -> Result<()> {
        run_scenario(async |engine: &RunningEngine| {
            let root = tempfile::tempdir()?;
            let mut console = Console::new(root.path().to_owned());
            let bot = Bot::connect_embedded(engine, BotOptions::named("Courier")).await?;
            let id = ContentId::generate();
            let hash = "a".repeat(64);
            let set: ContentSet = serde_json::from_value(json!({
                "assets":{"demo:models/coin.json":hash},
                "entries":[{"id":id, "key":"demo:coin", "schema_version":1,
                    "definition":{"kind":"item", "data":{
                        "material":"minecraft:paper", "display_name":[{"text":"Coin"}],
                        "model":{"path":"demo:models/coin.json", "hash":hash}
                    }}
                }]
            }))?;
            let registry =
                ItemRegistry::compile(&set, &BTreeMap::from([(id, "demo:coin".parse()?)]))
                    .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            engine.install_items(Arc::new(registry), "en").await?;
            let cmd = DeliveryCommand {
                request: OperationId::generate(),
                manifest: BlobId::digest(b"manifest"),
                release: ReleaseId::generate(),
                player: PlayerId(bot.uuid()),
                id,
                count: 2,
            };
            let report = RuntimeReport {
                phase: RuntimePhase::Serving,
                capabilities: BTreeSet::from(["items".into(), cmd.manifest.to_string()]),
                release: Some(cmd.release),
                ..Default::default()
            };
            let stale = DeliveryCommand {
                request: OperationId::generate(),
                manifest: BlobId::digest(b"old"),
                ..cmd
            };
            let offline = DeliveryCommand {
                request: OperationId::generate(),
                player: PlayerId(Uuid::from_u128(42)),
                ..cmd
            };
            for instruction in [stale, offline, cmd, cmd] {
                console.deliver(engine, &report, instruction).await;
            }
            let slots = engine.inventory(bot.uuid())?;
            assert_eq!(slots.len(), 1);
            assert_eq!(slots[&0], engine.describe_item(id, 2)?);
            let instance = InstanceId::generate();
            console.publish((instance, 7)).await?;
            let bytes = std::fs::read(root.path().join(RECEIPTS))?;
            let log: DeliveryLog = serde_json::from_slice(&bytes)?;
            assert_eq!((log.instance_id, log.generation), (instance, 7));
            assert_eq!(
                log.results,
                [
                    (stale.request, DeliveryStatus::Rejected),
                    (offline.request, DeliveryStatus::Offline),
                    (cmd.request, DeliveryStatus::Delivered),
                ]
            );
            bot.disconnect().await?;
            Ok::<_, anyhow::Error>(())
        })
        .await
    }
}
