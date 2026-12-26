//! Install the fonts and HUDs of the pinned content release and apply the
//! reserved `hud.show` and `hud.clear` console lines (`atoll:hud `).

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_content::{HudCommand, HudHandle, HudHandleId, HudScopeId, HudView};
use atoll_kraken::client::View;
use atoll_ops::{
    actors::REGISTRY_ARTIFACT,
    hud_live::{Command, PREFIX},
};
use atoll_pack::compiler::release_hud_registry;
use atoll_pumpkin::{HudContent, HudDeliveryError, HudScope, Huds, RunningEngine};
use atoll_types::{PlayerId, ReleaseId};

/// HUD runtime of one managed generation and the slots shown through the relay.
#[derive(Clone, Default)]
pub(crate) struct Commands {
    huds: Option<Huds>,
    scopes: BTreeMap<PlayerId, HudScopeId>,
    slots: BTreeMap<(PlayerId, u32), HudHandle>,
}

/// Load fonts and HUDs from the release's private registry artifact, or from
/// `staged`, the verified registry of its Java build, and install them.
/// Viewers see icons only once the proxy reports the same release applied;
/// others get the text runs. Pinned servers keep the same hooks for later
/// releases even if the first one has no HUDs.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
    staged: Option<&[u8]>,
) -> Result<Commands> {
    let Some(active) = active else {
        return Ok(Commands::default());
    };
    let huds = engine
        .install_huds(load(active, staged)?)
        .context("installing HUDs")?;
    Ok(Commands {
        huds: Some(huds),
        ..Commands::default()
    })
}

fn load((view, release): &(View, ReleaseId), staged: Option<&[u8]>) -> Result<HudContent> {
    let registry = view
        .artifact(REGISTRY_ARTIFACT)
        .or(staged)
        .map(release_hud_registry)
        .transpose()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?
        .unwrap_or_default();
    Ok(HudContent {
        registry: Arc::new(registry),
        release: Some(*release),
        direct_pack: false,
    })
}

impl Commands {
    /// Validate the complete registry away from the tick. The relay and its
    /// scopes and slot handles stay in place when the boundary runs.
    pub(crate) fn reload(
        &self,
        active: &(View, ReleaseId),
        staged: Option<&[u8]>,
    ) -> Result<impl FnOnce() + Send + 'static> {
        let huds = self.huds.clone().context("HUD runtime not installed")?;
        let content = load(active, staged)?;
        Ok(move || huds.replace(content))
    }

    /// The installed runtime, for inspection.
    #[cfg(test)]
    pub(crate) fn huds(&self) -> Option<&Huds> {
        self.huds.as_ref()
    }

    fn scope(&mut self, huds: &Huds, player: PlayerId, fresh: bool) -> Result<HudScopeId> {
        if !fresh && let Some(scope) = self.scopes.get(&player) {
            return Ok(*scope);
        }
        let scope = huds.open_scope(player, HudScope::Server)?;
        self.scopes.insert(player, scope);
        Ok(scope)
    }

    /// Only lines outside the reserved prefix return false. A malformed
    /// reserved line never reaches the game command dispatcher.
    pub(crate) fn handle(&mut self, line: &str) -> Result<bool> {
        let Some(payload) = line.strip_prefix(PREFIX) else {
            ensure!(line != PREFIX.trim_end(), "missing HUD command");
            return Ok(false);
        };
        let command = serde_json::from_str::<Command>(payload).context("invalid HUD command")?;
        let huds = self.huds.clone().context("no HUDs in the active release")?;
        match command {
            Command::Show {
                player,
                slot,
                release,
                hud,
                locale,
                values,
            } => {
                let view = HudView {
                    release,
                    hud,
                    locale: locale
                        .or_else(|| huds.locale(player))
                        .unwrap_or_else(|| "en".into()),
                    values,
                };
                if let Some(handle) = self.slots.get(&(player, slot)).copied() {
                    match huds.apply(HudCommand::Update {
                        handle,
                        view: view.clone(),
                    }) {
                        Ok(()) => return Ok(true),
                        // The player rejoined since: the old scope ended.
                        Err(HudDeliveryError::Scope | HudDeliveryError::Handle) => {
                            self.slots.remove(&(player, slot));
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                let mut fresh = false;
                loop {
                    let handle = HudHandle {
                        viewer: player,
                        scope: self.scope(&huds, player, fresh)?,
                        id: HudHandleId::generate(),
                    };
                    match huds.apply(HudCommand::Create {
                        handle,
                        view: view.clone(),
                    }) {
                        Ok(()) => {
                            self.slots.insert((player, slot), handle);
                            return Ok(true);
                        }
                        Err(HudDeliveryError::Scope) if !fresh => fresh = true,
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            Command::Clear { player, slot } => {
                let chosen: Vec<_> = self
                    .slots
                    .keys()
                    .filter(|(p, s)| *p == player && slot.is_none_or(|slot| slot == *s))
                    .copied()
                    .collect();
                for key in chosen {
                    if let Some(handle) = self.slots.remove(&key) {
                        match huds.apply(HudCommand::Remove { handle }) {
                            Ok(()) | Err(HudDeliveryError::Scope | HudDeliveryError::Handle) => {}
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use atoll_kraken::builtin::MESSAGE;
    use atoll_pack::compiler::{CompileOptions, Target, compile};
    use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
    use atoll_store::{Storage, Store};
    use atoll_testkit::{Bot, BotEvent, BotOptions};
    use atoll_types::{ContentId, NetworkId};
    use atoll_wire::hud::HudPacket;
    use serde_json::json;

    use super::*;
    use crate::content::{self, support};

    const WAIT: Duration = Duration::from_secs(20);

    // Publish a HUD through Kraken, restore the view through the SDK, install
    // it the way the managed runtime does and drive it through the relay.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn managed_release_installs_its_huds_and_the_relay_shows_them() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("instance");
        let store = Store::open(root.path().join("publisher"))?;
        let blobs = store.blobs();
        let hud = ContentId::generate();
        let source = |german: &str| {
            serde_json::from_value(json!({
                "assets":{},
                "entries":[
                    {"id":hud,"schema_version":1,"key":"demo:coins","definition":{"kind":"hud","data":{
                        "surface":"action_bar",
                        "elements":[{"anchor":"center","parts":[
                            {"kind":"text","packaged":"Coins ","translations":{"de":german}},
                            {"kind":"number","value":"coins"}
                        ]}]}}}
                ]
            }))
        };
        let pack = compile(
            &source("Münzen ")?,
            blobs,
            CompileOptions::new(Target::Java26_4_1),
        )?;
        let edited = compile(
            &source("Taler ")?,
            blobs,
            CompileOptions::new(Target::Java26_4_1),
        )?;
        let artifacts =
            BTreeMap::from([(REGISTRY_ARTIFACT.to_owned(), blobs.put(&pack.registry)?)]);
        let pin =
            support::provision_with_artifacts(store, NetworkId::generate(), &data, &[], artifacts)
                .await?;
        let settings = serde_json::from_value(json!({
            "consumer":"hub", "environment":"dev", "projection":pin.projection,
            "required_entry":pin.entry, "schema":MESSAGE
        }))?;
        let active = content::load(
            Some(settings),
            &data,
            &Default::default(),
            Some(pin.release),
        )
        .await?
        .context("no verified release")?;
        let pinned = (active.view, active.release);
        let engine = Engine::start(EngineConfig {
            data_dir: root.path().join("engine"),
            port: 0,
            online_mode: false,
            view_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        })
        .await?;
        assert!(install(&engine, None, None)?.huds().is_none());
        let mut commands = install(&engine, Some(&pinned), None)?;
        assert!(commands.huds().is_some());
        assert!(!commands.handle("say hello")?);
        assert!(commands.handle("atoll:hud {").is_err());

        let mut bot = Bot::connect(engine.local_addr(), BotOptions::named("Viewer")).await?;
        let player = PlayerId(bot.uuid());
        let started = tokio::time::Instant::now();
        while engine.online_players().is_empty() && started.elapsed() < WAIT {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let line = |command: &Command| -> Result<String> {
            Ok(format!("{PREFIX}{}", serde_json::to_string(command)?))
        };
        let show = |locale: Option<&str>, coins| Command::Show {
            player,
            slot: 1,
            release: pin.release,
            hud,
            locale: locale.map(Into::into),
            values: [("coins".into(), atoll_content::rich_text::Value::Int(coins))].into(),
        };
        let bar = |text: &'static str| move |e: &BotEvent| matches!(e, BotEvent::Hud(HudPacket::ActionBar(t)) if t == text);
        // The client locale (en_us) applies without an override.
        assert!(commands.handle(&line(&show(None, 3))?)?);
        bot.wait_for(bar("Coins 3"), WAIT).await?;
        // The same slot is updated in place with another locale.
        assert!(commands.handle(&line(&show(Some("de"), 4))?)?);
        bot.wait_for(bar("Münzen 4"), WAIT).await?;
        assert_eq!(commands.huds().map(|h| h.shown(player).len()), Some(1));
        assert!(commands.handle(&line(&Command::Clear { player, slot: None })?)?);
        bot.wait_for(bar(""), WAIT).await?;
        assert_eq!(commands.huds().map(|h| h.shown(player).len()), Some(0));
        assert!(commands.handle(&line(&show(Some("de"), 7))?)?);
        bot.wait_for(bar("Münzen 7"), WAIT).await?;
        let huds = commands.huds().cloned().context("missing HUDs")?;
        let handle = huds.shown(player)[0].handle;

        // A release without the artifact takes the registry of its Java build.
        let data = root.path().join("staged");
        let store = Store::open(root.path().join("staged-publisher"))?;
        let pin = support::provision_with_artifacts(
            store,
            NetworkId::generate(),
            &data,
            &[],
            BTreeMap::new(),
        )
        .await?;
        let settings = serde_json::from_value(json!({
            "consumer":"hub", "environment":"dev", "projection":pin.projection,
            "required_entry":pin.entry, "schema":MESSAGE
        }))?;
        let active = content::load(
            Some(settings),
            &data,
            &Default::default(),
            Some(pin.release),
        )
        .await?
        .context("no verified release")?;
        let pinned = (active.view, active.release);
        assert!(commands.reload(&pinned, Some(b"broken")).is_err());
        assert_eq!(huds.shown(player)[0].text, "Münzen 7");
        let switch = commands.reload(&pinned, Some(&edited.registry))?;
        engine
            .commands()
            .try_enqueue(move |_| switch())?
            .wait()
            .await?;
        bot.wait_for(bar("Taler 7"), WAIT).await?;
        assert_eq!(huds.shown(player)[0].handle, handle);
        assert!(commands.handle(&line(&show(None, 9))?).is_err());

        let empty = (pinned.0.clone(), ReleaseId::generate());
        let remove = commands.reload(&empty, None)?;
        engine
            .commands()
            .try_enqueue(move |_| remove())?
            .wait()
            .await?;
        bot.wait_for(bar(""), WAIT).await?;
        assert!(huds.shown(player).is_empty());
        bot.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }
}
