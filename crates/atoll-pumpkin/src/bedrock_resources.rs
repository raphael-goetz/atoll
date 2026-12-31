//! Connection-local opt-in, shared immutable registry. Nothing touches this
//! cache for Java players, default worlds or declined optional packs.
mod text;

use atoll_wire::bedrock::{
    link::Link,
    world::resources::{Pin, Registry},
};
use bytes::Bytes;
use pumpkin_core::net::bedrock::{BedrockClient, BedrockResources};
use pumpkin_data::{
    data_component_impl::{CustomDataImpl, CustomNameImpl, DamageImpl, LoreImpl},
    item_stack::ItemStack,
};
use pumpkin_nbt::{Nbt, compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::{
    client::{BlockProperty, ItemData},
    network_item::ItemStackWrapper,
};
use pumpkin_util::{text::TextComponent, translation::Locale};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::{
    net::TcpStream,
    sync::{OnceCell, Semaphore},
};

type Slot = OnceCell<Arc<Registry>>;
struct Installed {
    _slot: Arc<Slot>,
    registry: Arc<Registry>,
    gate: Arc<crate::PackGate>,
    locale: Locale,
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

fn installed(client: &BedrockClient) -> Option<&Installed> {
    let resources: &dyn std::any::Any = client.resources.get()?.as_ref();
    resources.downcast_ref::<Installed>()
}

/// Use the recipient's locale and page assignments at the last possible step.
pub(super) fn line(player: &pumpkin_core::entity::player::Player, text: &TextComponent) -> String {
    if let Some(resources) = player.client.bedrock().and_then(|client| installed(client)) {
        return resources.line(text);
    }
    let locale = player.config.load().locale.parse().unwrap_or(Locale::EnUs);
    text.0.to_bedrock_legacy(locale)
}

pub(super) fn active(client: &BedrockClient) -> Option<&Registry> {
    Some(&installed(client)?.registry)
}

pub(super) fn gate(client: &BedrockClient) -> Option<Arc<crate::PackGate>> {
    Some(installed(client)?.gate.clone())
}

pub(super) fn tables(client: &BedrockClient) -> Option<Arc<Registry>> {
    Some(Arc::clone(&installed(client)?.registry))
}

#[cfg(feature = "bedrock-test")]
impl crate::RunningEngine {
    /// Complete a Java profile's pending appearance from a synthetic PNG.
    /// No account lookup or external texture service is needed by a mixed test.
    pub fn bedrock_test_java_skin(
        &self,
        id: atoll_types::PlayerId,
        png: &[u8],
        slim: bool,
    ) -> io::Result<()> {
        let player = self
            .server
            .get_player_by_uuid(id.0)
            .filter(|player| player.client.java().is_some())
            .ok_or(io::ErrorKind::NotFound)?;
        let skin = pumpkin_core::entity::player::Player::skin_from_png(
            png,
            format!("atoll:fixture/{}", id.0),
            slim,
        )
        .ok_or(io::ErrorKind::InvalidData)?;
        player.update_bedrock_skin(skin);
        Ok(())
    }

    /// Supply the private pack index on a direct test connection, where there
    /// is no forwarding proxy. Never replace a live connection's tables.
    pub fn bedrock_test_index(
        &self,
        player: atoll_types::PlayerId,
        index: &[u8],
    ) -> io::Result<()> {
        use atoll_wire::pack_gate::Layer;
        use uuid::Uuid;

        let player = self
            .server
            .get_player_by_uuid(player.0)
            .ok_or(io::ErrorKind::NotFound)?;
        let client = player.client.bedrock().ok_or(io::ErrorKind::InvalidInput)?;
        client
            .resources
            .set(Arc::new(Installed {
                _slot: Arc::default(),
                registry: Arc::new(Registry::decode(index)?),
                gate: Arc::new(crate::PackGate {
                    session: Uuid::new_v4(),
                    revision: 1,
                    release: atoll_types::ReleaseId::generate(),
                    ready: true,
                    layers: vec![Layer {
                        uuid: Uuid::new_v4(),
                        name: "base".into(),
                        required: true,
                        usable: true,
                    }],
                }),
                locale: Locale::EnUs,
            }))
            .map_err(|_| io::ErrorKind::AlreadyExists.into())
    }
}

pub(super) fn registry(
    client: &BedrockClient,
    release: Option<atoll_types::ReleaseId>,
) -> Option<&Registry> {
    let installed = installed(client)?;
    crate::packs::usable(&installed.gate, release?).then_some(&installed.registry)
}

// A cancelled OnceCell initializer may be retried while the old blocking
// decode still runs. Reserve room before requesting an index of up to 8 MiB.
async fn load_registry(
    workers: &'static Semaphore,
    fetch: impl Future<Output = io::Result<Vec<u8>>>,
) -> io::Result<Arc<Registry>> {
    let permit = workers.acquire().await.map_err(io::Error::other)?;
    let bytes = fetch.await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        Registry::decode(&bytes).map(Arc::new)
    })
    .await
    .map_err(io::Error::other)?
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
            static WORKERS: Semaphore = Semaphore::const_new(4);
            requested = true;
            load_registry(&WORKERS, pin.fetch(link)).await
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
            locale: client
                .client_data
                .load()
                .as_ref()
                .as_ref()
                .and_then(|data| data.language_code.parse().ok())
                .unwrap_or(Locale::EnUs),
        }))
        .map_err(|_| io::ErrorKind::AlreadyExists.into())
}

impl Installed {
    fn line(&self, source: &TextComponent) -> String {
        self.component(source)
            .as_ref()
            .unwrap_or(source)
            .0
            .to_bedrock_legacy(self.locale)
    }
}

impl BedrockResources for Installed {
    fn component(&self, source: &TextComponent) -> Option<TextComponent> {
        text::mapped(&self.registry, source)
    }

    fn item(&self, stack: &ItemStack) -> Option<ItemStackWrapper> {
        // Only the engine stack carries Atoll identity. No contents of the
        // private custom data compound are copied to the phone.
        if stack.is_empty() {
            return None;
        }
        stack.get_data_component::<CustomDataImpl>()?;
        let key = crate::items::game_item_name(stack)?;
        let id = self.registry.item(&key)?;
        let mut display = NbtCompound::new();
        if let Some(name) = stack.get_data_component::<CustomNameImpl>() {
            display.put_string("Name", self.line(&name.name));
        }
        if let Some(lore) = stack.get_data_component::<LoreImpl>() {
            display.put_list(
                "Lore",
                lore.lines
                    .iter()
                    .map(|line| NbtTag::String(self.line(line).into_boxed_str()))
                    .collect(),
            );
        }
        let mut tag = NbtCompound::new();
        tag.put_compound("display", display);
        if let Some(wear) = stack.get_data_component::<DamageImpl>() {
            tag.put_int("Damage", wear.damage);
        }
        Some(ItemStackWrapper {
            id,
            stack_size: u16::from(stack.item_count),
            net_id: Some(stack.uid),
            block_runtime_id: pumpkin_protocol::codec::var_int::VarInt(
                self.registry.placement(&key).unwrap_or_default() as i32,
            ),
            nbt_data: Nbt::new(String::new(), tag),
            ..Default::default()
        })
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_busy_decoder_does_not_request_another_index() -> io::Result<()> {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let busy = SLOTS.acquire().await.map_err(io::Error::other)?;
        let fetched = std::cell::Cell::new(false);
        let request = load_registry(&SLOTS, async {
            fetched.set(true);
            assert_eq!(SLOTS.available_permits(), 0);
            Ok(Vec::new())
        });
        tokio::pin!(request);
        tokio::select! {
            biased;
            _ = &mut request => panic!("a busy decoder accepted another index"),
            () = std::future::ready(()) => {}
        }
        assert!(!fetched.get());
        drop(busy);
        assert!(request.await.is_err());
        assert!(fetched.get());
        assert_eq!(SLOTS.available_permits(), 1);
        Ok(())
    }
}
