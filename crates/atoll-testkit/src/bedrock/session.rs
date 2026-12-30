use super::{
    Bot, BotOptions, Error, Event, Result, State, actions,
    codec::{self, Reader, WritePacket},
    identity::Identity,
    transport::Link,
};
use std::{
    net::SocketAddr,
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

pub(super) struct Action {
    pub(super) id: u32,
    pub(super) body: Vec<u8>,
    pub(super) sent: oneshot::Sender<Result<()>>,
}

struct Session {
    link: Link,
    options: BotOptions,
    login: Option<Vec<u8>>,
    threshold: Option<usize>,
    shared: Arc<RwLock<State>>,
    tick: Arc<AtomicU64>,
    events: broadcast::Sender<Event>,
    updates: watch::Sender<Option<String>>,
    spawned: bool,
    started: bool,
}

pub(super) async fn connect(
    addr: SocketAddr,
    options: BotOptions,
    stage: &mut &'static str,
) -> Result<Bot> {
    let identity = Identity::new(&options)?;
    let link = Box::pin(Link::connect(addr, &options, &identity, stage)).await?;
    let server_key = link.server_key;
    let (events, rx) = broadcast::channel(4096);
    let (updates, observed) = watch::channel(None);
    let mut session = Session {
        link,
        login: Some(identity.login(addr, &options)?),
        options,
        threshold: None,
        shared: Arc::default(),
        tick: Arc::new(AtomicU64::new(1)),
        events,
        updates,
        spawned: false,
        started: false,
    };
    *stage = "network settings";
    session
        .write(193, &session.options.protocol.to_be_bytes())
        .await?;
    while !session.spawned {
        let frame = session.link.read().await?;
        session.receive(&frame).await?;
        if session.started {
            *stage = "initial chunks and spawn";
        } else if session.threshold.is_some() {
            *stage = "login and the pack stack";
        }
    }
    let (actions, inbox) = mpsc::channel(64);
    let shared = session.shared.clone();
    let tick = session.tick.clone();
    let name = session.options.name.clone();
    let task = tokio::spawn(async move {
        let result = session.run(inbox).await;
        if let Err(e) = &result {
            let reason = match e {
                Error::Disconnected(message) => message.clone(),
                _ => e.to_string(),
            };
            session.updates.send_replace(Some(reason.clone()));
            let _ = session.events.send(Event::Disconnected(reason));
        }
        result
    });
    Ok(Bot {
        name,
        uuid: identity.uuid,
        server_key,
        shared,
        tick,
        actions,
        events: rx,
        updates: observed,
        task,
    })
}

impl Session {
    async fn write(&self, id: u32, body: &[u8]) -> Result<()> {
        self.link
            .write(&codec::encode(id, body, self.threshold)?)
            .await
    }

    async fn run(&mut self, mut inbox: mpsc::Receiver<Action>) -> Result<()> {
        loop {
            tokio::select! {
                frame=self.link.read()=>self.receive(&frame?).await?,
                action=inbox.recv()=> {
                    let Some(action) = action else {
                        return self.write(5,&[0,1]).await;
                    };
                    let result = self.write(action.id,&action.body).await;
                    let failed = result.is_err();
                    let _ = action.sent.send(result);
                    if failed { return Err(Error::Closed); }
                }
            }
        }
    }

    async fn receive(&mut self, frame: &[u8]) -> Result<()> {
        let batch = codec::decode(frame, self.threshold.is_some())?;
        let mut input = Reader::new(&batch);
        while !input.remaining().is_empty() {
            let mut packet = Reader::new(input.bytes()?);
            let header = packet.var()?;
            if header > 0x3fff {
                return Err(Error::Invalid("invalid packet header"));
            }
            if header >> 12 != 0 {
                continue;
            }
            let id = header & 1023;
            let response = self.process(id, &mut packet).map_err(|error| match error {
                Error::Disconnected(_) | Error::Status(_) => error,
                _ => Error::Packet {
                    id,
                    source: Box::new(error),
                },
            })?;
            if let Some((reply, data)) = response {
                self.write(reply, &data).await?;
                if id == 61 {
                    let state = self.shared.read().unwrap_or_else(PoisonError::into_inner);
                    let _ = self
                        .events
                        .send(Event::DimensionAcknowledged(state.dimension));
                }
            }
        }
        Ok(())
    }

    fn process(&mut self, id: u32, input: &mut Reader<'_>) -> Result<Option<(u32, Vec<u8>)>> {
        let mut state = self.shared.write().unwrap_or_else(PoisonError::into_inner);
        let mut reply = None;
        let event = match id {
            143 => {
                let limit = input.u16()?;
                if input.u16()? != 0 {
                    return Err(Error::Invalid("expected Deflate compression"));
                }
                self.threshold = Some(usize::from(limit));
                return Ok(Some((
                    1,
                    self.login
                        .take()
                        .ok_or(Error::Invalid("duplicate network settings"))?,
                )));
            }
            2 => match i32::from_be_bytes(input.array()?) {
                0 => return Ok(Some((129, vec![0]))), // Request self-contained chunks.
                3 if self.started => {
                    // SetLocalPlayerAsInitialized belongs to the initial login.
                    // Later worlds on this connection use ChangeDimensionAck.
                    if !self.spawned {
                        let mut ready = Vec::new();
                        ready.long(state.entity_id as u64);
                        reply = Some((113, ready));
                        self.spawned = true;
                    }
                    Some(Event::Spawned)
                }
                n => return Err(Error::Status(n)),
            },
            6 | 7 | 82 | 83 => {
                reply = state.packs.receive(self.options.packs, id, input)?;
                Some(Event::Packs)
            }
            115 => {
                let stamp = input.u64()?;
                return Ok(input.bool()?.then(|| {
                    let mut pong = stamp.to_le_bytes().to_vec();
                    pong.push(1);
                    (115, pong)
                }));
            }
            _ if state.terrain.observe(id, input)? => Some(Event::Terrain),
            _ => state.observe(id, input)?,
        };
        match &event {
            Some(Event::Disconnected(reason)) => return Err(Error::Disconnected(reason.clone())),
            Some(Event::Position(_)) if id == 11 => {
                self.started = true;
                let mut radius = Vec::new();
                radius.signed(i32::from(self.options.view_distance));
                radius.push(self.options.view_distance);
                reply = Some((69, radius));
            }
            Some(Event::Position(_)) if id == 19 && state.teleported => {
                let tick = self.tick.fetch_add(1, Ordering::Relaxed);
                reply = Some((
                    144,
                    actions::teleport_ack(state.position, state.yaw, state.pitch, tick),
                ));
            }
            Some(Event::Position(_)) if id == 61 => {
                reply = Some((36, actions::dimension_ack(state.entity_id)));
            }
            Some(Event::Respawn { state: 0, .. }) if self.options.auto_respawn => {
                reply = Some((45, actions::respawn_ready(state.entity_id)));
            }
            Some(Event::Respawn { state: 1, .. }) => {
                reply = Some((36, actions::respawn_action(state.entity_id)));
            }
            _ => {}
        }
        drop(state);
        if let Some(event) = event {
            let _ = self.events.send(event);
        }
        self.updates.send_replace(None);
        Ok(reply)
    }
}
