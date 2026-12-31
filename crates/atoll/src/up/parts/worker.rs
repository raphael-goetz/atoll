//! One outbox follower per network. Only subscribed providers have a
//! receiver, and each receiver holds just the latest requested position.
//! A slow guest cannot grow the queue or delay another provider's cursor.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use atoll_control::{
    ROUND_CONFIRMED,
    settlement::{clock, failures},
};
use atoll_part::{ActiveSet, recipe::Execution};
use atoll_store::{
    Error, Event, EventStream, ReadTransaction, Result, Storage, WriteTransaction,
    parts::{CHANGED, CURSORS, SETS},
};
use tokio::{
    sync::{Semaphore, watch},
    task::{JoinSet, spawn_blocking},
};

use super::{Host, denied, effects, entries, unavailable};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Source {
    Round,
    Entry,
    Publication(String, u32),
}

impl Source {
    fn subscription(kind: &str, version: u32) -> Option<Self> {
        match kind {
            "atoll.round.confirmed" if version == 1 => Some(Self::Round),
            "atoll.entry.released" | "atoll.entry.retired" if version == 1 => Some(Self::Entry),
            _ if kind.starts_with("atoll.") => None,
            _ => Some(Self::Publication(kind.into(), version)),
        }
    }

    fn event(event: &Event) -> Option<Self> {
        match event.topic.as_str() {
            ROUND_CONFIRMED => Some(Self::Round),
            entries::TOPIC => Some(Self::Entry),
            effects::PUBLISHED => Some(Self::Publication(
                event.payload["kind"].as_str()?.into(),
                event.payload["version"].as_u64()?.try_into().ok()?,
            )),
            _ => None,
        }
    }
}

struct Consumer {
    host: Arc<Host>,
    active: ActiveSet,
    part: String,
    sources: BTreeSet<Source>,
    slots: Arc<Semaphore>,
}

/// Build routes once per generation. Inactive providers and direct callers
/// never occupy a worker, queue slot or semaphore permit.
fn subscriptions(active: &ActiveSet) -> impl Iterator<Item = (&str, BTreeSet<Source>)> {
    active.parts().filter_map(|part| {
        let sources: BTreeSet<_> = part
            .documents
            .recipes
            .values()
            .filter(|r| r.scope == Execution::Network)
            .filter_map(|r| r.on.as_ref())
            .filter_map(|on| Source::subscription(&on.event, on.version))
            .collect();
        (!sources.is_empty()).then_some((part.manifest.id.as_str(), sources))
    })
}

impl Consumer {
    // Checking the generation in this writer is essential even on a failed
    // delivery. An outgoing worker must never advance a new owner's cursor.
    fn finish(&self, position: u64, success: Option<bool>) -> Result<()> {
        let network = self.host.network;
        let key = (network, self.part.clone());
        let generation = self.active.generation();
        self.host.store.write(|tx| {
            if tx
                .get(SETS, &network)?
                .is_none_or(|r| r.value.generation != generation)
            {
                return Err(denied());
            }
            match success {
                Some(true) => failures::clear(tx, network, &self.part, generation, Some(position))?,
                Some(false) => {
                    failures::record(tx, network, &self.part, generation, Some(position))?
                }
                None => {}
            }
            let prior = tx.get(CURSORS, &key)?;
            if prior.as_ref().is_none_or(|r| r.value < position) {
                tx.put(
                    CURSORS,
                    &key,
                    &position,
                    Some(prior.map_or(0, |r| r.version)),
                )?;
            }
            Ok(())
        })
    }

    async fn process(self: &Arc<Self>, event: Event) -> Result<()> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| unavailable())?;
        let this = self.clone();
        spawn_blocking(move || {
            let _slot = slot;
            let success = this.host.dispatch(&this.active, &this.part, &event).is_ok();
            // The guest receipt is durable before acknowledging the source.
            // A crash between writes replays the receipt, never its effects.
            this.finish(event.seq, Some(success))
        })
        .await?
    }

    async fn follow(self: Arc<Self>, mut notices: watch::Receiver<u64>) -> Result<()> {
        let this = self.clone();
        let initial = *notices.borrow();
        let (mut after, retries) = spawn_blocking(move || {
            let n = this.host.network;
            this.host.store.read(|tx| {
                let start = tx
                    .get(CURSORS, &(n, this.part.clone()))?
                    .map_or(initial, |r| r.value);
                Ok((start, failures::positions(tx, n, &this.part)?))
            })
        })
        .await??;
        for seq in retries {
            let mut stream = self.host.store.subscribe_from(seq.saturating_sub(1));
            let event = stream
                .recv()
                .await?
                .filter(|e| e.seq == seq)
                .ok_or(Error::Corrupt("missing part delivery"))?;
            self.process(event).await?;
        }
        let network = serde_json::to_value(self.host.network)?;
        loop {
            let through = *notices.borrow_and_update();
            let mut advanced = after;
            // A subscription prefetches up to 64 events. Release any unread
            // payloads before sleeping, especially on quiet subscriptions.
            let mut stream = self.host.store.subscribe_from(after);
            while after < through {
                let event = stream.recv().await?.ok_or_else(unavailable)?;
                after = event.seq;
                if event.payload["network"] == network
                    && Source::event(&event).is_some_and(|s| self.sources.contains(&s))
                {
                    self.process(event).await?;
                    advanced = after;
                }
            }
            drop(stream);
            if advanced < after {
                let this = self.clone();
                spawn_blocking(move || this.finish(after, None)).await??;
            }
            if notices.changed().await.is_err() {
                return Ok(());
            }
        }
    }
}

impl Host {
    async fn listen(self: &Arc<Self>) -> Result<()> {
        let host = self.clone();
        // Take the tail first. A switch racing index construction is either
        // reflected in this index or will force another rebuild below.
        let (tail, active) = spawn_blocking(move || {
            let tail = host.store.read(|tx| tx.outbox_tail())?;
            host.offer_commands()?;
            host.active().map(|active| (tail, active))
        })
        .await??;
        let slots = Arc::new(Semaphore::new(4));
        let mut jobs = JoinSet::new();
        let mut routes = BTreeMap::<Source, Vec<watch::Sender<u64>>>::new();
        for (part, sources) in subscriptions(&active) {
            let (send, recv) = watch::channel(tail);
            for source in &sources {
                routes.entry(source.clone()).or_default().push(send.clone());
            }
            let consumer = Arc::new(Consumer {
                host: self.clone(),
                active: active.clone(),
                part: part.to_owned(),
                sources,
                slots: slots.clone(),
            });
            jobs.spawn(consumer.follow(recv));
        }
        let mut stream = self.store.subscribe_from(tail);
        let network = serde_json::to_value(self.network)?;
        loop {
            tokio::select! {
                item=stream.recv()=>{
                    let event=item?.ok_or_else(unavailable)?;
                    if event.payload["network"]!=network {continue}
                    if event.topic==CHANGED {return Ok(())}
                    if let Some(source)=Source::event(&event) && let Some(targets)=routes.get(&source){
                        for target in targets {target.send_replace(event.seq);}
                    }
                }
                Some(done)=jobs.join_next(),if !jobs.is_empty()=>{
                    // A saturated retry list stops only this consumer. Its
                    // cursor is intact for the next switch or restart.
                    if !matches!(done,Ok(Ok(()))){
                        tracing::warn!("A part stopped accepting deliveries. Check Settings → Parts.");
                    }
                }
            }
        }
    }

    pub(in crate::up) async fn run(self: Arc<Self>) {
        let events = async {
            loop {
                if self.listen().await.is_err() {
                    tracing::warn!("Could not read part deliveries. Atoll will reconnect.");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        };
        let alarms = async {
            loop {
                let result = clock::run(self.store.clone(), self.network, |alarm| {
                    let host = self.clone();
                    async move { spawn_blocking(move || host.wake(&alarm)).await? }
                })
                .await;
                if result.is_err() {
                    tracing::warn!("Could not read part alarms. Atoll will reconnect.");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        };
        tokio::join!(events, alarms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_ops::{Context, Principal};
    use atoll_store::{Store, parts::InstalledSet};
    use atoll_types::NetworkId;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn a_hundred_idle_parts_create_no_background_consumers() {
        let parts = (0..100)
            .map(|i| {
                let header = format!(
                    r#"
format = 1
id = "idle.provider_{i}"
version = "1.0.0"
host = "^1"
provide = [{{id="idle.words_{i}", kind="texts", file="en.json"}}]
"#
                );
                let files = BTreeMap::from([
                    ("part.toml".into(), header.into_bytes()),
                    ("en.json".into(), br#"{"hello":"Welcome"}"#.to_vec()),
                ]);
                atoll_part::check_files(files, &[], &[], &BTreeMap::new()).unwrap()
            })
            .collect();
        let active = ActiveSet::from_checked(1, parts, &BTreeMap::new(), |_| {
            panic!("unexpected file access")
        })
        .unwrap();
        assert_eq!(active.parts().count(), 100);
        assert_eq!(subscriptions(&active).count(), 0);
    }

    #[test]
    fn only_durable_sources_have_routes_and_publications_keep_their_version() {
        for name in ["atoll.interaction.accepted", clock::EVENT, "atoll.unknown"] {
            assert!(Source::subscription(name, 1).is_none());
        }
        let event = Event {
            seq: 5,
            topic: effects::PUBLISHED.into(),
            payload: json!({"kind":"garden.harvest","version":2}),
        };
        assert_eq!(
            Source::event(&event),
            Source::subscription("garden.harvest", 2)
        );
        assert_ne!(
            Source::event(&event),
            Source::subscription("garden.harvest", 1)
        );
        assert_ne!(
            Source::event(&event),
            Source::subscription("garden.planted", 2)
        );
    }

    #[tokio::test]
    async fn a_failed_notice_survives_coalescing_and_an_old_worker_cannot_ack_a_new_set()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let other = NetworkId::generate();
        let part = "trail.beacon_quests".to_owned();
        let key = (network, part.clone());
        let (bad, through) = store.write(|tx| {
            let set = InstalledSet {
                generation: 1,
                ..Default::default()
            };
            tx.put(SETS, &network, &set, Some(0))?;
            let start = tx.append("unrelated", ())?;
            tx.put(CURSORS, &key, &start, Some(0))?;
            let bad = tx.append(ROUND_CONFIRMED, json!({"network":network}))?;
            tx.append(ROUND_CONFIRMED, json!({"network":other}))?;
            Ok((bad, tx.append("unrelated", ())?))
        })?;
        let folder =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let consumer = Arc::new(Consumer {
            host: Arc::new(Host::new(
                store.clone(),
                network,
                Context::new(Principal::anonymous()),
                Default::default(),
            )),
            active: ActiveSet::from_folders(1, &[folder.canonicalize()?]).unwrap(),
            part: part.clone(),
            sources: BTreeSet::from([Source::Round]),
            slots: Arc::new(Semaphore::new(1)),
        });
        let (send, recv) = watch::channel(bad);
        send.send_replace(through);
        drop(send);
        consumer.clone().follow(recv).await?;
        assert!(consumer.host.sandbox.get().is_none());
        store.write(|tx| {
            assert_eq!(failures::positions(tx, network, &part)?, [bad]);
            assert_eq!(tx.get(CURSORS, &key)?.unwrap().value, through);
            tx.put(
                SETS,
                &network,
                &InstalledSet {
                    generation: 2,
                    ..Default::default()
                },
                Some(1),
            )?;
            Ok(())
        })?;
        assert!(consumer.finish(bad, Some(true)).is_err());
        assert_eq!(
            store.read(|tx| failures::positions(tx, network, &part))?,
            [bad]
        );
        Ok(())
    }
}
