//! One pending snapshot per managed generation. Only the supervisor can
//! offer it, after receiving the same instruction again from the monitor.
//! Preparation never has a queue handle and cannot change live state.

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use atoll_control::{ReloadFailure, RuntimeReport};
use atoll_node::{Reload, RuntimeLink};
use atoll_pumpkin::{
    PreparedScenes, RunningEngine, Sounds,
    furniture::{FurnitureContent, FurnitureSwitch},
    items::PreparedItems,
};
use atoll_store::BlobId;
use atoll_types::{ContentId, TemplateId};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::{actors, content, furniture, hud, items, menus, mobs, scenes, sounds};

type Switch = Box<dyn FnOnce() + Send>;

struct Snapshot {
    items: PreparedItems,
    menus: menus::Prepared,
    actors: Option<Arc<mobs::Content>>,
    mobs: Switch,
    furniture: FurnitureContent,
    hud: Switch,
    sounds: Box<dyn FnOnce(bool) + Send>,
    scenes: Option<PreparedScenes>,
}

#[derive(Clone)]
struct Runtimes {
    hud: hud::Commands,
    sounds: Sounds,
    template: Option<TemplateId>,
    mobs: Option<atoll_pumpkin::mobs::Mobs>,
}

/// Everything here runs beside the ticker, including encoders and layout
/// compilation. The previous projection remains the only visible one.
async fn prepare(
    request: Reload,
    data: PathBuf,
    capabilities: BTreeSet<String>,
    locale: String,
    required: Option<(ContentId, String)>,
    runtimes: Runtimes,
) -> Result<Snapshot> {
    let source = request
        .source
        .as_ref()
        .map_err(|message| anyhow::anyhow!("{message}"))?;
    let active = content::load(
        Some(content::Content::staged(request.instance, source, required)),
        &data,
        &capabilities,
        Some(request.release),
    )
    .await
    .context("The staged content did not pass verification.")?
    .context("The staged content is missing.")?;
    let prepared = items::reload(&active, &data, source.manifest, &locale)
        .await
        .context("The item build does not match the new release.")?;
    tokio::task::spawn_blocking(move || {
        let Runtimes {
            hud,
            sounds,
            template,
            mobs,
        } = runtimes;
        let staged = prepared.as_ref().map(items::Prepared::source);
        let bytes = staged.as_deref();
        let pinned = (active.view, active.release);
        let actors =
            mobs::load(Some(&pinned), bytes).context("The mob or rig registry is invalid.")?;
        let layout = hud::load(&pinned, bytes).context("The HUD registry is invalid.")?;
        let schedule =
            sounds::prepare(&pinned, bytes, template).context("The sound registry is invalid.")?;
        let scenes = scenes::reload(
            actors.as_deref(),
            &layout.registry,
            &schedule.registry,
            hud.huds().cloned().context("HUD runtime not installed")?,
            sounds.clone(),
        )
        .context("The scene registry is invalid.")?;
        Ok(Snapshot {
            items: items::encode(active.release, prepared, &locale)
                .context("An item cannot be represented by this server.")?,
            menus: menus::prepare(&pinned, bytes).context("The menu registry is invalid.")?,
            furniture: furniture::load(&pinned, bytes)
                .context("The furniture registry is invalid.")?,
            mobs: Box::new(
                mobs::reload(mobs, actors.as_deref())
                    .context("The mob definitions changed beyond their drops.")?,
            ),
            actors,
            hud: Box::new(hud.reload(layout)?),
            sounds: Box::new(move |same_build| {
                if same_build {
                    sounds.repin(active.release);
                } else {
                    sounds.replace(active.release, schedule.registry, schedule.seed);
                }
            }),
            scenes,
        })
    })
    .await
    .context("Content preparation stopped.")?
}

struct Pending {
    request: Reload,
    worker: JoinHandle<Result<Snapshot>>,
}

/// One ordered list for this generation. All fallible work precedes the
/// boundary. An added runtime contributes a prepared, infallible switch.
struct Activation {
    request: Reload,
    same_build: bool,
    menus: menus::Prepared,
    actions: Vec<Switch>,
    furniture: FurnitureSwitch,
    actors: Option<Arc<mobs::Content>>,
}

impl Activation {
    /// `same_build` says that the server already runs the Java build of the
    /// next release. Then nothing that comes from the pack has changed, and
    /// music, scenes and open windows go on.
    fn new(engine: &RunningEngine, request: Reload, next: Snapshot, same_build: bool) -> Self {
        let items = engine.switch_items(next.items);
        let actors = engine.actors();
        let sounds = next.sounds;
        let (previous, release) = (request.expected, request.release);
        let (end_scenes, offer_scenes) = engine.switch_scenes(next.scenes, same_build);
        // The packs come before everything that asks for them. Scenes that have
        // to end do so next, while their sounds, titles and actors still are
        // those they started with, and the new ones are offered last.
        let actions: Vec<Switch> = vec![
            Box::new(engine.switch_packs(previous, release, same_build)),
            Box::new(end_scenes),
            Box::new(move || {
                items();
            }),
            Box::new(engine.repin_blocks(release)),
            next.mobs,
            Box::new(move || actors.repin(previous, release)),
            next.hud,
            Box::new(move || sounds(same_build)),
            Box::new(offer_scenes),
        ];
        Self {
            request,
            same_build,
            menus: next.menus,
            furniture: engine.switch_furniture(next.furniture),
            actions,
            actors: next.actors,
        }
    }

    fn install(
        &mut self,
        menus: &menus::Commands,
        capabilities: &BTreeSet<String>,
    ) -> Result<bool> {
        let source = self
            .request
            .source
            .as_ref()
            .map_err(|_| anyhow::anyhow!("No staged release."))?;
        ensure!(
            source.capabilities.is_subset(capabilities),
            "Required server capabilities changed."
        );
        let Some(furniture) = self.furniture.try_enter() else {
            return Ok(false);
        };
        menus.switch(
            self.request.expected,
            &mut self.menus,
            self.same_build,
            || {
                for switch in self.actions.drain(..) {
                    switch();
                }
                furniture();
            },
        )
    }
}

pub(super) struct Driver {
    locale: String,
    required: Option<(ContentId, String)>,
    manifest: Option<BlobId>,
    sounds: Sounds,
    pending: Option<Pending>,
    waiting: Option<Activation>,
}

impl Driver {
    pub(super) fn new(
        locale: String,
        required: Option<(ContentId, String)>,
        manifest: Option<BlobId>,
        sounds: Sounds,
    ) -> Self {
        Self {
            locale,
            required,
            manifest,
            sounds,
            pending: None,
            waiting: None,
        }
    }

    pub(super) async fn poll(
        &mut self,
        engine: &RunningEngine,
        link: &RuntimeLink,
        report: &mut RuntimeReport,
        actors: &mut actors::Commands,
    ) {
        report.withdrawn = None;
        let Some(request) = link
            .reload()
            .filter(|request| Some(request.expected) == report.release)
        else {
            self.waiting = None;
            report.reload_failure = None;
            if let Some(job) = self.pending.take() {
                job.worker.abort();
            }
            // This loop awaits every submitted tick receipt before reading
            // another instruction. No older preparation can now install.
            report.withdrawn = link.withdrawal(report.release);
            return;
        };
        if report
            .reload_failure
            .as_ref()
            .is_some_and(|failure| failure.release == request.release)
        {
            return;
        }
        report.reload_failure = None;
        if let Err(error) = self.advance(request, engine, link, report, actors).await {
            // Only the short public stage description crosses the link. The
            // causes stay in the log of this server.
            warn!(release = %request.release, error = format!("{error:#}"), "content update refused");
            report.reload_failure = Some(ReloadFailure {
                release: request.release,
                message: error.to_string(),
            });
        }
    }

    async fn advance(
        &mut self,
        request: &Reload,
        engine: &RunningEngine,
        link: &RuntimeLink,
        report: &mut RuntimeReport,
        actors: &mut actors::Commands,
    ) -> Result<()> {
        if let Some(job) = &self.pending
            && !job.worker.is_finished()
        {
            return Ok(());
        }
        if let Some(job) = self.pending.take()
            && &job.request == request
        {
            let snapshot = job.worker.await.context("Content preparation stopped.")??;
            actors.verify_rigs(snapshot.actors.as_deref())?;
            let source = job.request.source.as_ref();
            let same_build = source.is_ok_and(|source| source.manifest == self.manifest);
            self.waiting = Some(Activation::new(engine, job.request, snapshot, same_build));
        }
        let Some(mut activation) = self.waiting.take().filter(|a| &a.request == request) else {
            self.pending = Some(Pending {
                request: request.clone(),
                worker: tokio::spawn(prepare(
                    request.clone(),
                    request.directory(),
                    report.capabilities.clone(),
                    self.locale.clone(),
                    self.required.clone(),
                    Runtimes {
                        hud: actors.hud.clone(),
                        sounds: self.sounds.clone(),
                        template: link.template(),
                        mobs: engine.mobs(),
                    },
                )),
            });
            return Ok(());
        };
        let source = request
            .source
            .as_ref()
            .map_err(|_| anyhow::anyhow!("No staged release."))?;
        let mut next = report.clone();
        next.release = Some(request.release);
        if let Some(previous) = self.manifest {
            next.capabilities.remove(&previous.to_string());
            next.capabilities.remove(items::CAPABILITY);
        }
        if let Some(manifest) = source.manifest {
            next.capabilities.insert(items::CAPABILITY.into());
            next.capabilities.insert(manifest.to_string());
        }
        let mut required = link.requirements().clone();
        required.release = next.release;
        next.validate(&required)
            .context("The server no longer meets the launch requirements.")?;
        let capabilities = next.capabilities.clone();
        let menus = actors.menu.clone();
        let receipt = engine
            .commands()
            .try_enqueue_content(move |_| {
                let result = activation.install(&menus, &capabilities);
                // Drop old menus and uninstalled snapshots on the supervisor.
                (activation, result)
            })
            .context("The server could not queue the update.")?;
        let (tick, (activation, result)) = receipt
            .wait()
            .await
            .context("The server stopped before the update.")?;
        if !result? {
            self.waiting = Some(activation);
            return Ok(());
        }
        actors.repin(activation.actors);
        self.manifest = source.manifest;
        *report = next;
        info!(tick, previous = %request.expected, release = %request.release, "live content applied");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
