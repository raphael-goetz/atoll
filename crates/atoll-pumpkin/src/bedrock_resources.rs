//! Connection-local opt-in, shared immutable registry. Nothing touches this
//! cache for Java players, default worlds or declined optional packs.
use atoll_wire::bedrock::{
    link::Link,
    world::resources::{Pin, Registry},
};
use bytes::Bytes;
use pumpkin_core::net::bedrock::{BedrockClient, BedrockResources};
use pumpkin_protocol::bedrock::client::{BlockProperty, ItemData};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::{net::TcpStream, sync::OnceCell};

type Slot = OnceCell<Arc<Registry>>;
struct Installed {
    _slot: Arc<Slot>,
    registry: Arc<Registry>,
    gate: Arc<crate::PackGate>,
}

fn slot(pin: Pin) -> io::Result<Arc<Slot>> {
    static REGISTRIES: LazyLock<Mutex<HashMap<Pin, Weak<Slot>>>> = LazyLock::new(Mutex::default);
    let mut entries = REGISTRIES
        .lock()
        .map_err(|_| io::Error::other("Registry unavailable"))?;
    entries.retain(|_, entry| entry.strong_count() != 0);
    if let Some(entry) = entries.get(&pin).and_then(Weak::upgrade) {
        return Ok(entry);
    }
    let slot = Arc::new(Slot::new());
    entries.insert(pin, Arc::downgrade(&slot));
    Ok(slot)
}

pub(super) fn gate(client: &BedrockClient) -> Option<Arc<crate::PackGate>> {
    let resources: &dyn std::any::Any = client.resources.get()?.as_ref();
    Some(resources.downcast_ref::<Installed>()?.gate.clone())
}

pub(crate) async fn install(
    link: &mut Link<TcpStream>,
    pin: Option<Pin>,
    client: &BedrockClient,
) -> io::Result<()> {
    let Some(pin) = pin else {
        return Ok(());
    };
    let snapshot = link.receive().await?;
    if snapshot == [0] {
        return Ok(());
    }
    let gate = crate::PackGate::decode(&snapshot).map_err(|_| io::ErrorKind::InvalidData)?;
    if !gate.base_usable(gate.release) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let slot = slot(pin)?;
    let mut requested = false;
    let registry = slot
        .get_or_try_init(|| async {
            requested = true;
            let bytes = pin.fetch(link).await?;
            tokio::task::spawn_blocking(move || Registry::decode(&bytes).map(Arc::new))
                .await
                .map_err(io::Error::other)?
        })
        .await?
        .clone();
    if !requested {
        link.send(&[0]).await?;
    }
    client
        .resources
        .set(Arc::new(Installed {
            _slot: slot,
            registry,
            gate: Arc::new(gate),
        }))
        .map_err(|_| io::ErrorKind::AlreadyExists.into())
}

impl BedrockResources for Installed {
    fn blocks(&self, entries: &mut Vec<BlockProperty>) {
        self.registry.blocks(entries);
    }
    fn items(&self, entries: &mut Vec<ItemData>) {
        self.registry.items(entries);
    }
    fn actor_identifiers(&self) -> Option<Bytes> {
        self.registry.actors().map(Bytes::copy_from_slice)
    }
}
