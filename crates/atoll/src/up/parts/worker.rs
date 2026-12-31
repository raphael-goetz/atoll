//! One outbox follower per network. Only subscribed providers have a
//! receiver, and each receiver holds just the latest requested position.
//! A slow guest cannot grow the queue or delay another provider's cursor.
//! An event that a part could not take is tried again after growing pauses.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use atoll_control::{
    ROUND_CONFIRMED,
    settlement::{clock, failures},
};
use atoll_ops::parts::RECHECK;
use atoll_part::{ActiveSet, recipe::Execution};
use atoll_store::{
    Error, Event, EventStream, ReadTransaction, Result, Storage, WriteTransaction,
    parts::{CHANGED, CURSORS, SETS},
};
use atoll_types::ErrorCode;
use tokio::{
    sync::{Semaphore, watch},
    task::{JoinSet, spawn_blocking},
    time::{Instant, sleep, sleep_until},
};

use super::{Host, denied, effects, entries, unavailable};

/// The first pause before another try. Every further one doubles it.
const PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(300);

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

    /// The position after which a part hears this source. A subscription that
    /// an update adds does not reach back to earlier events.
    fn since(&self, listens: &BTreeMap<String, u64>) -> u64 {
        let names: &[&str] = match self {
            Self::Round => &["atoll.round.confirmed"],
            Self::Entry => &["atoll.entry.released", "atoll.entry.retired"],
            Self::Publication(kind, _) => &[kind],
        };
        let known = names.iter().filter_map(|name| listens.get(*name));
        known.min().copied().unwrap_or_default()
    }
}

/// Failed events of one part and the time of their next try. The store keeps
/// the positions. After a restart or an update each is due at once.
struct Retries {
    pause: Duration,
    waiting: BTreeMap<u64, (Instant, u32)>,
}

impl Retries {
    fn failed(&mut self, position: u64) {
        let tries = self.waiting.get(&position).map_or(0, |(_, tries)| *tries);
        let pause = self.pause.saturating_mul(1 << tries.min(16));
        self.waiting.insert(
            position,
            (Instant::now() + pause.min(LONGEST_PAUSE), tries + 1),
        );
    }

    fn due(&self) -> Option<u64> {
        let now = Instant::now();
        self.waiting
            .iter()
            .find_map(|(position, (at, _))| (*at <= now).then_some(*position))
    }

    fn next(&self) -> Instant {
        let first = self.waiting.values().map(|(at, _)| *at).min();
        first.unwrap_or_else(|| Instant::now() + LONGEST_PAUSE)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    Accepted,
    /// The store has this position for another try.
    Failed,
    /// The list of failed events has no room. The cursor stays before it.
    Full,
}

type Deliver = dyn Fn(&Event) -> Result<()> + Send + Sync;

struct Consumer {
    host: Arc<Host>,
    generation: u64,
    part: String,
    sources: BTreeSet<Source>,
    slots: Arc<Semaphore>,
    pause: Duration,
    deliver: Box<Deliver>,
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
    fn new(
        host: Arc<Host>,
        active: ActiveSet,
        part: &str,
        sources: BTreeSet<Source>,
        slots: Arc<Semaphore>,
    ) -> Self {
        let generation = active.generation();
        let (receiver, id) = (host.clone(), part.to_owned());
        Self {
            host,
            generation,
            part: part.to_owned(),
            sources,
            slots,
            pause: PAUSE,
            deliver: Box::new(move |event| receiver.dispatch(&active, &id, event)),
        }
    }

    // Checking the generation in this writer is essential even on a failed
    // delivery. An outgoing worker must never advance a new owner's cursor.
    fn finish(&self, position: u64, success: Option<bool>) -> Result<()> {
        let network = self.host.network;
        let key = (network, self.part.clone());
        let generation = self.generation;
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

    async fn process(self: &Arc<Self>, event: Event) -> Result<Outcome> {
        let slot = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| unavailable())?;
        let this = self.clone();
        spawn_blocking(move || {
            let _slot = slot;
            let success = (this.deliver)(&event).is_ok();
            // The guest receipt is durable before acknowledging the source.
            // A crash between writes replays the receipt, never its effects.
            match this.finish(event.seq, Some(success)) {
                Ok(()) if success => Ok(Outcome::Accepted),
                Ok(()) => Ok(Outcome::Failed),
                Err(Error::Rejected(e)) if e.code == ErrorCode::RateLimited => Ok(Outcome::Full),
                Err(error) => Err(error),
            }
        })
        .await?
    }

    async fn retry(self: &Arc<Self>, retries: &mut Retries) -> Result<()> {
        while let Some(position) = retries.due() {
            let mut stream = self.host.store.subscribe_from(position.saturating_sub(1));
            let event = stream
                .recv()
                .await?
                .filter(|e| e.seq == position)
                .ok_or(Error::Corrupt("missing part delivery"))?;
            if self.process(event).await? == Outcome::Accepted {
                retries.waiting.remove(&position);
            } else {
                retries.failed(position);
            }
        }
        Ok(())
    }

    /// A consumer that cannot read the store comes back by itself. It ends
    /// with the notices only.
    async fn keep(self: Arc<Self>, notices: watch::Receiver<u64>) {
        let mut pause = self.pause;
        while self.clone().follow(notices.clone()).await.is_err() {
            tracing::warn!(part = %self.part, "A part stopped accepting deliveries. Atoll starts it again.");
            sleep(pause).await;
            pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
        }
    }

    async fn follow(self: Arc<Self>, mut notices: watch::Receiver<u64>) -> Result<()> {
        let this = self.clone();
        let initial = *notices.borrow();
        let (mut after, sources, failed) = spawn_blocking(move || {
            let n = this.host.network;
            this.host.store.read(|tx| {
                let start = tx
                    .get(CURSORS, &(n, this.part.clone()))?
                    .map_or(initial, |r| r.value);
                let set = tx.get(SETS, &n)?.map(|row| row.value);
                let part = set.and_then(|mut set| set.parts.remove(&this.part));
                let listens = part.map(|part| part.listens).unwrap_or_default();
                let sources: BTreeMap<_, _> = this
                    .sources
                    .iter()
                    .map(|source| (source.clone(), source.since(&listens)))
                    .collect();
                let first = sources.values().min().copied().unwrap_or_default();
                let failed = failures::positions(tx, n, &this.part)?;
                Ok((start.max(first), sources, failed))
            })
        })
        .await??;
        let now = Instant::now();
        let mut retries = Retries {
            pause: self.pause,
            waiting: failed.into_iter().map(|seq| (seq, (now, 0))).collect(),
        };
        let network = serde_json::to_value(self.host.network)?;
        loop {
            self.retry(&mut retries).await?;
            let through = *notices.borrow_and_update();
            let mut advanced = after;
            let mut full = false;
            // A subscription prefetches up to 64 events. Release any unread
            // payloads before sleeping, especially on quiet subscriptions.
            let mut stream = self.host.store.subscribe_from(after);
            while after < through {
                let event = stream.recv().await?.ok_or_else(unavailable)?;
                let position = event.seq;
                if event.payload["network"] == network
                    && Source::event(&event)
                        .and_then(|source| sources.get(&source))
                        .is_some_and(|since| position > *since)
                {
                    match self.process(event).await? {
                        Outcome::Accepted => {}
                        Outcome::Failed => retries.failed(position),
                        Outcome::Full => {
                            full = true;
                            break;
                        }
                    }
                    advanced = position;
                    // A long backlog must not hold up what failed before it.
                    self.retry(&mut retries).await?;
                }
                after = position;
            }
            drop(stream);
            if advanced < after {
                let this = self.clone();
                spawn_blocking(move || this.finish(after, None)).await??;
            }
            tokio::select! {
                changed = notices.changed(), if !full => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
                // Also the way out for an event that found the list full.
                () = sleep_until(retries.next()) => {}
            }
        }
    }
}

impl Host {
    async fn listen(self: &Arc<Self>) -> Result<()> {
        let host = self.clone();
        // Take the tail first. A switch racing index construction is either
        // reflected in this index or will force another rebuild below.
        let (tail, loaded) = spawn_blocking(move || {
            let tail = host.store.read(|tx| tx.outbox_tail())?;
            let loaded = host.loaded()?;
            host.offer_commands(&loaded.active)?;
            Ok::<_, Error>((tail, loaded))
        })
        .await??;
        let active = &loaded.active;
        let slots = Arc::new(Semaphore::new(4));
        let mut jobs = JoinSet::new();
        let mut routes = BTreeMap::<Source, Vec<watch::Sender<u64>>>::new();
        for (part, sources) in subscriptions(active) {
            let (send, recv) = watch::channel(tail);
            for source in &sources {
                routes.entry(source.clone()).or_default().push(send.clone());
            }
            let consumer =
                Consumer::new(self.clone(), active.clone(), part, sources, slots.clone());
            jobs.spawn(Arc::new(consumer).keep(recv));
        }
        let mut stream = self.store.subscribe_from(tail);
        let network = serde_json::to_value(self.network)?;
        let recheck = sleep(RECHECK);
        tokio::pin!(recheck);
        loop {
            tokio::select! {
                // A part that stays out can come back without a switch. The
                // events of the meantime wait before its cursor.
                () = &mut recheck, if !loaded.broken.is_empty() => {
                    let host = self.clone();
                    let now = spawn_blocking(move || host.loaded()).await??;
                    if now.broken.keys().ne(loaded.broken.keys()) {
                        return Ok(());
                    }
                    recheck.as_mut().reset(Instant::now() + RECHECK);
                }
                item=stream.recv()=>{
                    let event=item?.ok_or_else(unavailable)?;
                    if event.payload["network"]!=network {continue}
                    if event.topic==CHANGED {return Ok(())}
                    if let Some(source)=Source::event(&event) && let Some(targets)=routes.get(&source){
                        for target in targets {target.send_replace(event.seq);}
                    }
                }
                // The routes keep every consumer going. Only a panic ends one,
                // and the cursors in the store are all that a new one needs.
                Some(_)=jobs.join_next(),if !jobs.is_empty()=>return Err(unavailable()),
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
    use atoll_store::{
        BlobId, Store,
        parts::{InstalledSet, save},
    };
    use atoll_types::NetworkId;
    use serde_json::{Value, json};
    use std::{
        path::Path,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    const PART: &str = "trail.beacon_quests";

    fn quests(store: &Store, network: NetworkId) -> (Arc<Host>, ActiveSet) {
        let folder =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let active = ActiveSet::from_folders(1, &[folder.canonicalize().unwrap()]).unwrap();
        let context = Context::new(Principal::anonymous());
        let auth = atoll_auth::Authenticator::new(store.clone());
        let host = Host::new(store.clone(), network, context, auth, Default::default());
        (Arc::new(host), active)
    }

    fn install(tx: &mut atoll_store::WriteTx, network: NetworkId) -> Result<()> {
        let set = InstalledSet {
            generation: 1,
            ..Default::default()
        };
        tx.put(SETS, &network, &set, Some(0))?;
        Ok(())
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("{what}");
    }

    #[tokio::test]
    async fn failed_events_come_back_without_a_restart_and_hold_up_nobody() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let round =
            |tx: &mut atoll_store::WriteTx| tx.append(ROUND_CONFIRMED, json!({"network":network}));
        let (start, busy, quiet) = store.write(|tx| {
            install(tx, network)?;
            Ok((tx.outbox_tail()?, round(tx)?, round(tx)?))
        })?;
        let (host, active) = quests(&store, network);
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let broken = Arc::new(AtomicBool::new(false));
        let mut consumer = Consumer::new(
            host,
            active,
            PART,
            BTreeSet::from([Source::Round]),
            Arc::new(Semaphore::new(1)),
        );
        consumer.pause = Duration::from_millis(20);
        let (seen, fails) = (delivered.clone(), broken.clone());
        consumer.deliver = Box::new(move |event| {
            let mut seen = seen.lock().unwrap();
            seen.push(event.seq);
            // The first round meets two busy moments.
            let crowd = seen.iter().filter(|seq| **seq == busy).count() < 3;
            if fails.load(Ordering::SeqCst) || (event.seq == busy && crowd) {
                return Err(unavailable());
            }
            Ok(())
        });
        store.write(|tx| {
            let key = (network, PART.to_owned());
            tx.put(CURSORS, &key, &start, Some(0)).map(drop)
        })?;
        let (send, recv) = watch::channel(quiet);
        let worker = tokio::spawn(Arc::new(consumer).keep(recv));
        let waiting = || {
            store
                .read(|tx| failures::positions(tx, network, PART))
                .unwrap()
        };
        until("the busy round has to arrive", || {
            delivered.lock().unwrap().len() == 4 && waiting().is_empty()
        })
        .await;
        assert_eq!(*delivered.lock().unwrap(), [busy, quiet, busy, busy]);

        // The list has 64 places. The next failure waits in front of the
        // cursor and nothing is lost when the part works again.
        broken.store(true, Ordering::SeqCst);
        let last = store.write(|tx| {
            for _ in 0..65 {
                round(tx)?;
            }
            round(tx)
        })?;
        send.send_replace(last);
        until("the list of failures has to fill", || waiting().len() == 64).await;
        broken.store(false, Ordering::SeqCst);
        until("every round has to arrive", || {
            let cursor = store
                .read(|tx| tx.get(CURSORS, &(network, PART.to_owned())))
                .unwrap();
            waiting().is_empty() && cursor.unwrap().value == last
        })
        .await;
        drop(send);
        worker.await.unwrap();
        Ok(())
    }

    #[tokio::test]
    async fn an_update_that_adds_a_subscription_does_not_replay_earlier_rounds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let round =
            |tx: &mut atoll_store::WriteTx| tx.append(ROUND_CONFIRMED, json!({"network":network}));
        let released =
            |tx: &mut atoll_store::WriteTx| tx.append(entries::TOPIC, json!({"network":network}));
        let switch = |tx: &mut atoll_store::WriteTx, generation: u64, listens: Value| {
            let part = serde_json::from_value(json!({
                "version":"1.0.0", "enabled":true, "release":BlobId::digest(b"release"),
                "git":null, "issuer":"reviewer", "grants":[], "exports":{}, "requires":{},
                "choices":{}, "listens":listens,
            }))?;
            let set = InstalledSet {
                generation,
                parts: BTreeMap::from([(PART.to_owned(), part)]),
            };
            let version = tx.get(SETS, &network)?.map_or(0, |row| row.version);
            save(tx, network, &set, version).map(drop)
        };
        let (pending, new) = store.write(|tx| {
            switch(tx, 1, json!({"atoll.entry.released":0}))?;
            round(tx)?;
            let pending = released(tx)?;
            round(tx)?;
            switch(
                tx,
                2,
                json!({"atoll.entry.released":0,"atoll.round.confirmed":0}),
            )?;
            Ok((pending, round(tx)?))
        })?;
        let (host, active) = quests(&store, network);
        let mut consumer = Consumer::new(
            host,
            active,
            PART,
            BTreeSet::from([Source::Round, Source::Entry]),
            Arc::new(Semaphore::new(1)),
        );
        consumer.generation = 2;
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let seen = delivered.clone();
        consumer.deliver = Box::new(move |event| {
            seen.lock().unwrap().push(event.seq);
            Ok(())
        });
        let (send, recv) = watch::channel(new);
        drop(send);
        Arc::new(consumer).follow(recv).await?;
        assert_eq!(*delivered.lock().unwrap(), [pending, new]);
        Ok(())
    }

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

    // The checker accepts the events of Atoll by this prefix. One without an
    // adapter would start no recipe, and nobody would notice.
    #[test]
    fn every_event_that_the_checker_accepts_has_an_adapter() {
        let host = atoll_part::catalogue().unwrap();
        let events = host
            .iter()
            .filter(|(_, item)| item.kind == atoll_part::HostKind::Event);
        let mut names = Vec::new();
        for (name, item) in events.filter(|(name, _)| name.starts_with("atoll.")) {
            // Clicks and alarms arrive through calls of their own.
            assert!(
                ["atoll.interaction.accepted", clock::EVENT].contains(&name.as_str())
                    || Source::subscription(name, item.version).is_some(),
                "{name}"
            );
            names.push(name);
        }
        assert_eq!(names.len(), 5, "{names:?}");
    }

    #[tokio::test]
    async fn a_failed_notice_survives_coalescing_and_an_old_worker_cannot_ack_a_new_set()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let other = NetworkId::generate();
        let part = PART.to_owned();
        let key = (network, part.clone());
        let (bad, through) = store.write(|tx| {
            install(tx, network)?;
            let start = tx.append("unrelated", ())?;
            tx.put(CURSORS, &key, &start, Some(0))?;
            let bad = tx.append(ROUND_CONFIRMED, json!({"network":network}))?;
            tx.append(ROUND_CONFIRMED, json!({"network":other}))?;
            Ok((bad, tx.append("unrelated", ())?))
        })?;
        let (host, active) = quests(&store, network);
        let consumer = Arc::new(Consumer::new(
            host,
            active,
            PART,
            BTreeSet::from([Source::Round]),
            Arc::new(Semaphore::new(1)),
        ));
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
