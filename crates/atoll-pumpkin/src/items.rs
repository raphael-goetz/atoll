//! Custom items inside the engine: Java encoding, stable identity, refresh,
//! delivery and the interaction hooks of patches P036 through P039.
//!
//! The installed [`ItemRegistry`] is the only source of appearance and
//! behavior. A stack carries only its permanent ID and schema version in
//! `minecraft:custom_data`; every other component is rebuilt from the
//! registry on join, so renames and tooltip edits reach saved stacks while the
//! identity stays fixed. See `docs/architecture/items.md`.

mod clicks;
#[cfg(test)]
pub(crate) mod containers;
mod extra;

use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
};

use atoll_content::{
    ContentId, EquipmentSlot, ItemComponents, ItemIdentity, ItemRegistry, ItemText, Key, StackError,
};
use atoll_types::{PlayerId, ReleaseId};
use pumpkin_core::{
    entity::player::Player,
    item::{
        hooks::{ItemAction, ItemHook},
        items::projectile_weapon::ProjectileWeaponItem,
    },
    net::ClientPlatform,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::{
            player_interact_at_entity::PlayerInteractAtEntityEvent, player_login::PlayerLoginEvent,
        },
    },
    server::Server,
};
use pumpkin_data::{
    data_component::DataComponent,
    data_component_impl::{
        ChargedProjectilesImpl, CustomDataImpl, CustomNameImpl, DamageImpl, DataComponentImpl,
        EquipmentSlot as EngineSlot, ItemModelImpl, LoreImpl, read_data,
    },
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_inventory::{Inventory, player::player_inventory::PlayerInventory};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer, java::client::play::CSetPlayerInventory,
};
use pumpkin_util::{Hand, permission::PermissionLvl, text::TextComponent};
use uuid::Uuid;

use crate::RunningEngine;
use clicks::{Clicks, Outcome, TickEnd};

pub use atoll_wire::items::SlotStack;

const ID: &str = "atoll:id";
const SCHEMA: &str = "atoll:schema_version";
const INERT: &str = "atoll:inert";
const ICON: &str = "atoll:menu_icon";
/// Model shown for a stack whose definition is retired or unknown.
pub const RETIRED_MODEL: &str = "minecraft:barrier";

/// Why a custom stack could not be encoded, delivered or used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ItemError {
    /// No registry is installed on this engine.
    #[error("no item registry installed")]
    NoRegistry,
    /// The registry refused the ID, count or locale.
    #[error(transparent)]
    Stack(#[from] atoll_content::StackError),
    /// The engine has no such vanilla material.
    #[error("unknown vanilla material")]
    Material,
    /// The pinned engine cannot represent this component without loss.
    #[error("component {0} is not supported by the engine yet")]
    Unsupported(&'static str),
    /// The player is not on this server.
    #[error("player is not online on this server")]
    Offline,
    /// The forwarding proxy has not confirmed this release's base pack.
    #[error("item pack is not active for this player")]
    PackUnavailable,
    /// No free inventory slot. Nothing was inserted.
    #[error("player inventory is full")]
    InventoryFull,
    /// The engine or the player's inventory is temporarily unavailable.
    #[error("engine unavailable")]
    Unavailable,
}

/// One stack of a delivery and the place it should go to.
#[derive(Clone, Copy, Debug)]
pub struct GivenStack {
    /// Permanent item ID.
    pub item: ContentId,
    /// Stack count.
    pub count: u8,
    /// Preferred inventory slot, 0 to 35.
    pub slot: Option<u8>,
    /// Equipment slot to wear it in.
    pub worn: Option<EquipmentSlot>,
}

/// Cloneable handle for deliveries, independent of the engine's owner.
#[derive(Clone)]
pub struct ItemGiver {
    items: Arc<ItemRuntime>,
    server: Weak<Server>,
    commands: crate::CommandQueue,
}

fn worn_slot(slot: EquipmentSlot) -> Option<EngineSlot> {
    Some(match slot {
        EquipmentSlot::Head => EngineSlot::HEAD,
        EquipmentSlot::Chest => EngineSlot::CHEST,
        EquipmentSlot::Legs => EngineSlot::LEGS,
        EquipmentSlot::Feet => EngineSlot::FEET,
        EquipmentSlot::OffHand => EngineSlot::OFF_HAND,
        _ => return None,
    })
}

/// Death drops and respawn both clear these slots. Check after locking so
/// neither can clear the inventory between the check and the delivery.
pub(crate) fn delivery_slots(
    player: &Player,
) -> Result<std::sync::RwLockWriteGuard<'_, [ItemStack; PlayerInventory::MAIN_SIZE]>, ItemError> {
    let slots = player
        .inventory()
        .main_inventory
        .write()
        .map_err(|_| ItemError::Unavailable)?;
    if player.living_entity.is_dead_or_dying() || player.is_respawning() {
        return Err(ItemError::Unavailable);
    }
    Ok(slots)
}

impl ItemGiver {
    /// Give all stacks to an online player at the next tick boundary, or
    /// change nothing. A stack whose place is taken goes to the first free
    /// inventory slot.
    pub async fn give_all(&self, player: Uuid, stacks: &[GivenStack]) -> Result<(), ItemError> {
        let release = self.items.current().ok_or(ItemError::NoRegistry)?;
        let stacks = stacks
            .iter()
            .map(|given| Ok((*given, release.stack(given.item, given.count)?)))
            .collect::<Result<Vec<_>, ItemError>>()?;
        let runtime = Arc::clone(&self.items);
        let server = self.server.clone();
        let receipt = self
            .commands
            .try_enqueue(move |_| {
                let server = server.upgrade().ok_or(ItemError::Unavailable)?;
                // A release switch may already be ahead of this command.
                let active = runtime.current().ok_or(ItemError::NoRegistry)?;
                if !Arc::ptr_eq(&release, &active) {
                    return Err(ItemError::Unavailable);
                }
                let online = server
                    .get_player_by_uuid(player)
                    .ok_or(ItemError::Offline)?;
                if stacks
                    .iter()
                    .any(|(given, _)| !active.visible(given.item, &server, player))
                {
                    return Err(ItemError::PackUnavailable);
                }
                let inventory = online.inventory();
                let mut slots = delivery_slots(&online)?;
                let mut worn = inventory
                    .entity_equipment
                    .lock()
                    .map_err(|_| ItemError::Unavailable)?;
                // Work on copies, so a kit without enough room changes nothing.
                let mut next = slots.clone();
                let mut wear = Vec::new();
                let mut rest = Vec::new();
                for (given, stack) in stacks {
                    if let Some(slot) = given.worn.and_then(worn_slot)
                        && worn.get(&slot).is_empty()
                        && wear.iter().all(|(other, _)| *other != slot)
                    {
                        wear.push((slot, stack));
                    } else if let Some(slot) = given.slot.and_then(|i| next.get_mut(usize::from(i)))
                        && slot.is_empty()
                    {
                        *slot = stack;
                    } else {
                        rest.push(stack);
                    }
                }
                for stack in rest {
                    *next
                        .iter_mut()
                        .find(|old| old.is_empty())
                        .ok_or(ItemError::InventoryFull)? = stack;
                }
                *slots = next;
                // The engine announces new equipment with its next tick.
                for (slot, stack) in wear {
                    worn.put(&slot, stack);
                }
                drop(worn);
                drop(slots);
                online.sync_inventory_to_client();
                Ok(())
            })
            .map_err(|_| ItemError::Unavailable)?;
        receipt.wait().await.map_err(|_| ItemError::Unavailable)?.1
    }
}

/// How an engine stack relates to the installed registry.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Classified {
    /// No Atoll identity. Vanilla handling applies.
    Vanilla,
    /// Atoll identity without a valid ID or version. Kept untouched, never active.
    Malformed,
    /// An identity with a readable schema version.
    Custom {
        /// Permanent identity read from the stack.
        identity: ItemIdentity,
        /// The stack carries the retired fallback marker.
        inert: bool,
    },
}

/// Read the Atoll identity of an engine stack.
fn classify(stack: &ItemStack) -> Classified {
    let Some(data) = stack.get_data_component::<CustomDataImpl>() else {
        return Classified::Vanilla;
    };
    let atoll = data
        .data
        .child_tags
        .iter()
        .any(|(key, _)| key.starts_with("atoll:"));
    if !atoll {
        return Classified::Vanilla;
    }
    let id = data
        .data
        .get_string(ID)
        .and_then(|text| ContentId::from_str(text).ok());
    let schema = data
        .data
        .get_int(SCHEMA)
        .and_then(|version| u32::try_from(version).ok());
    match (id, schema) {
        (Some(id), Some(schema_version)) => Classified::Custom {
            identity: ItemIdentity { id, schema_version },
            inert: data.data.get_byte(INERT).is_some(),
        },
        _ => Classified::Malformed,
    }
}

/// The identity a game receives after the item hook permits an interaction.
/// A custom stack never impersonates its vanilla carrier.
pub(crate) fn game_item_name(stack: &ItemStack) -> Option<String> {
    match classify(stack) {
        Classified::Vanilla => Some(format!("minecraft:{}", stack.item.registry_key)),
        Classified::Custom {
            identity,
            inert: false,
        } => Some(identity.id.to_string()),
        Classified::Custom { inert: true, .. } | Classified::Malformed => None,
    }
}

/// The match policy observes accepted uses of custom items, then stops the
/// carrier from interacting with the block or being placed.
pub(crate) fn vanilla_block_use(stack: &ItemStack) -> bool {
    matches!(classify(stack), Classified::Vanilla)
}

/// Reuse exactly the release's canonical stack, including its identity tag.
/// A missing ID must never produce the vanilla carrier.
pub(crate) fn game_stack(release: Option<&Installed>, name: &str, count: u8) -> Option<ItemStack> {
    if !(1..=99).contains(&count) {
        return None;
    }
    if let Some(key) = name.strip_prefix("minecraft:") {
        let item = Item::from_registry_key(key).filter(|item| item.id != Item::AIR.id)?;
        return Some(ItemStack::new(count, item));
    }
    release?.stack(name.parse().ok()?, count).ok()
}

/// Mark a menu icon that borrows a custom item's model. It has no identity, so
/// it counts as malformed and is never usable, and a client cannot create it.
pub(crate) fn icon() -> CustomDataImpl {
    let mut data = NbtCompound::new();
    data.put_byte(ICON, 1);
    CustomDataImpl::new(data)
}

fn is_icon(stack: &ItemStack) -> bool {
    stack
        .get_data_component::<CustomDataImpl>()
        .is_some_and(|data| data.data.child_tags.len() == 1 && data.data.get_byte(ICON).is_some())
}

fn component(id: DataComponent, data: Box<dyn DataComponentImpl>) -> ComponentEntry {
    (id, Some(data))
}

type ComponentEntry = (DataComponent, Option<Box<dyn DataComponentImpl>>);

fn decoded(
    id: DataComponent,
    name: &'static str,
    tag: NbtTag,
) -> Result<ComponentEntry, ItemError> {
    read_data(id, &tag)
        .map(|data| component(id, data))
        .ok_or(ItemError::Unsupported(name))
}

fn text(value: &ItemText) -> Result<TextComponent, ItemError> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|_| ItemError::Unsupported("minecraft:custom_name"))
}

fn identity(identity: ItemIdentity, inert: bool) -> Result<ComponentEntry, ItemError> {
    let mut data = NbtCompound::new();
    data.put_string(ID, identity.id.to_string());
    data.put_int(
        SCHEMA,
        i32::try_from(identity.schema_version).map_err(|_| ItemError::Unsupported(SCHEMA))?,
    );
    if inert {
        data.put_byte(INERT, 1);
    }
    Ok(component(
        DataComponent::CustomData,
        CustomDataImpl::new(data).to_dyn(),
    ))
}

fn material(key: &Key) -> Result<&'static Item, ItemError> {
    if key.namespace() != "minecraft" {
        return Err(ItemError::Material);
    }
    Item::from_registry_key(key.path())
        .filter(|item| item.id != Item::AIR.id)
        .ok_or(ItemError::Material)
}

/// Encode a canonical registry stack with the pinned Java components.
///
/// The styled name goes into `minecraft:custom_name`, because the pinned
/// engine keeps only a translation key in `minecraft:item_name`. Every run
/// carries explicit `italic`, so clients render it like an item name.
fn encode_inner(
    registry: &ItemRegistry,
    locale: &str,
    stack: &atoll_content::ItemStack,
    depth: usize,
) -> Result<ItemStack, ItemError> {
    // Remainders carry their complete component patch, including any next remainder.
    if depth > 16 {
        return Err(ItemError::Unsupported("minecraft:use_remainder"));
    }
    let mut patch = vec![identity(stack.custom_data, false)?];
    // Without a custom model the base material's own look applies.
    if let Some(model) = &stack.item_model {
        patch.push(component(
            DataComponent::ItemModel,
            ItemModelImpl {
                id: model.to_string().into(),
            }
            .to_dyn(),
        ));
    }
    patch.extend([component(
        DataComponent::CustomName,
        CustomNameImpl {
            name: text(&stack.display_name)?,
        }
        .to_dyn(),
    )]);
    if !stack.lore.is_empty() {
        let lines = stack.lore.iter().map(text).collect::<Result<_, _>>()?;
        patch.push(component(DataComponent::Lore, LoreImpl { lines }.to_dyn()));
    }
    let own = own_group(stack.item_model.as_ref(), stack.custom_data.id);
    components(&stack.patch, &own, &mut patch)?;
    extra::components(registry, locale, &stack.patch, depth, &mut patch)?;
    Ok(ItemStack::new_with_component(
        stack.count,
        material(&stack.material)?,
        patch,
    ))
}

fn components(
    patch: &ItemComponents,
    own_group: &str,
    out: &mut Vec<ComponentEntry>,
) -> Result<(), ItemError> {
    use DataComponent as C;
    if let Some(size) = patch.max_stack_size {
        out.push(decoded(
            C::MaxStackSize,
            "minecraft:max_stack_size",
            NbtTag::Int(i32::from(size)),
        )?);
    }
    if let Some(glint) = patch.enchantment_glint_override {
        out.push(decoded(
            C::EnchantmentGlintOverride,
            "minecraft:enchantment_glint_override",
            NbtTag::Byte(i8::from(glint)),
        )?);
    }
    if let Some(rarity) = patch.rarity {
        let name = serde_json::to_value(rarity)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or(ItemError::Unsupported("minecraft:rarity"))?;
        out.push(decoded(
            C::Rarity,
            "minecraft:rarity",
            NbtTag::String(name.into()),
        )?);
    }
    if patch.unbreakable {
        out.push(decoded(
            C::Unbreakable,
            "minecraft:unbreakable",
            NbtTag::Compound(NbtCompound::new()),
        )?);
    }
    if let Some(data) = &patch.custom_model_data {
        let mut compound = NbtCompound::new();
        compound.put_list(
            "floats",
            data.floats.iter().copied().map(NbtTag::Float).collect(),
        );
        compound.put_list(
            "flags",
            data.flags
                .iter()
                .map(|flag| NbtTag::Byte(i8::from(*flag)))
                .collect(),
        );
        compound.put_list(
            "strings",
            data.strings
                .iter()
                .map(|text| NbtTag::String(text.as_str().into()))
                .collect(),
        );
        compound.put_list(
            "colors",
            data.colors.iter().copied().map(NbtTag::Int).collect(),
        );
        out.push(decoded(
            C::CustomModelData,
            "minecraft:custom_model_data",
            NbtTag::Compound(compound),
        )?);
    }
    if let Some(durability) = patch.durability {
        out.push(decoded(
            C::MaxDamage,
            "minecraft:max_damage",
            NbtTag::Int(durability),
        )?);
    }
    if let Some(value) = patch.enchantable {
        let mut compound = NbtCompound::new();
        compound.put_int("value", value);
        out.push(decoded(
            C::Enchantable,
            "minecraft:enchantable",
            NbtTag::Compound(compound),
        )?);
    }
    if let Some(food) = &patch.food {
        let mut compound = NbtCompound::new();
        compound.put_int("nutrition", food.nutrition);
        compound.put_float("saturation", food.saturation);
        compound.put_bool("can_always_eat", food.can_always_eat);
        out.push(decoded(
            C::Food,
            "minecraft:food",
            NbtTag::Compound(compound),
        )?);
    }
    if let Some(action) = &patch.consumable {
        let (animation, sound) = match action.animation {
            atoll_content::ConsumeAnimation::Eat => ("eat", "minecraft:entity.generic.eat"),
            atoll_content::ConsumeAnimation::Drink => ("drink", "minecraft:entity.generic.drink"),
        };
        let mut compound = NbtCompound::new();
        compound.put_float("consume_seconds", action.consume_seconds);
        compound.put_string("animation", animation.into());
        compound.put_string("sound", sound.into());
        compound.put_bool("has_consume_particles", action.consume_particles);
        out.push(decoded(
            C::Consumable,
            "minecraft:consumable",
            NbtTag::Compound(compound),
        )?);
    }
    if let Some(cooldown) = &patch.use_cooldown {
        let mut compound = NbtCompound::new();
        compound.put_float("seconds", cooldown.seconds);
        compound.put_string("cooldown_group", cooldown_group(patch, own_group));
        out.push(decoded(
            C::UseCooldown,
            "minecraft:use_cooldown",
            NbtTag::Compound(compound),
        )?);
    }
    Ok(())
}

/// The explicit group, or the item's own group so that items sharing a
/// material never share a cooldown.
fn cooldown_group(patch: &ItemComponents, own_group: &str) -> String {
    patch
        .use_cooldown
        .as_ref()
        .and_then(|cooldown| cooldown.group.as_ref())
        .map_or_else(|| own_group.to_owned(), Key::to_string)
}

/// An item's own cooldown group: its model selector, or for an item without
/// a model a group named after its permanent ID, never its base material.
fn own_group(model: Option<&Key>, id: ContentId) -> String {
    model.map_or_else(
        || format!("atoll:item/{id}").to_ascii_lowercase(),
        Key::to_string,
    )
}

/// A canonical stack with the server-recorded wear of `damage`. Wear and the
/// load of a crossbow are the only mutable state a custom stack carries. Wear
/// is valid only below the
/// definition's durability, so neither a refresh nor a release switch can
/// repair, break or invent it. Clients cannot write it: creative input of
/// custom stacks is refused, and every other path copies server stacks.
fn worn(canonical: ItemStack, damage: i32) -> Option<ItemStack> {
    if damage == 0 {
        return Some(canonical);
    }
    let max = canonical.get_max_damage().unwrap_or(0);
    if damage < 0 || damage >= max || canonical.is_unbreakable() {
        return None;
    }
    let mut stack = canonical;
    stack.set_data_component(DamageImpl { damage });
    Some(stack)
}

/// `canonical` with the projectile that the engine loaded into the crossbow
/// `stack`: one arrow or firework rocket. Anything else is no valid load and is
/// left out, so the stack does not match and a refresh unloads it. Clients
/// cannot write a load, for the same reason as wear.
fn loaded(mut canonical: ItemStack, stack: &ItemStack) -> ItemStack {
    let load = stack
        .patch
        .iter()
        .find(|(id, _)| *id == DataComponent::ChargedProjectiles)
        .and_then(|(_, data)| data.as_ref());
    let one_projectile = stack
        .get_data_component::<ChargedProjectilesImpl>()
        .is_some_and(|charged| match charged.projectiles.as_slice() {
            [projectile] => ItemStack::read_item_stack(projectile).is_some_and(|projectile| {
                projectile.item_count == 1
                    && ProjectileWeaponItem::is_arrow_or_firework(projectile.item)
            }),
            _ => false,
        });
    if let Some(load) = load
        && canonical.item.id == Item::CROSSBOW.id
        && one_projectile
    {
        canonical
            .patch
            .push((DataComponent::ChargedProjectiles, Some(load.clone())));
    }
    canonical
}

fn fallback(stack: &ItemStack, id: ItemIdentity) -> ItemStack {
    loaded(
        retired(stack.item, stack.item_count, id, stack.get_damage()),
        stack,
    )
}

// A saved look belongs to the previous connection. Until the new socket
// confirms its pack, show only a vanilla icon and keep the original identity.
fn awaiting_pack(stack: &ItemStack, id: ItemIdentity) -> ItemStack {
    let mut held = fallback(stack, id);
    held.set_data_component(CustomNameImpl {
        name: TextComponent::text("Waiting for resource pack"),
    });
    held.set_data_component(LoreImpl {
        lines: vec![TextComponent::text("This item needs the server's pack")],
    });
    held
}

/// The defined fallback for a retired or unknown definition. Material, count,
/// identity and recorded wear stay; presentation becomes a labeled barrier and
/// every behavior component is dropped. The identity is never removed.
fn retired(material: &'static Item, count: u8, id: ItemIdentity, damage: i32) -> ItemStack {
    let mut patch = Vec::with_capacity(5);
    // Keep an already worn piece in its owner's slot without inheriting
    // protection or allowing another equip from the vanilla carrier.
    if material
        .components
        .iter()
        .any(|(key, _)| *key == DataComponent::Equippable)
    {
        patch.push((DataComponent::AttributeModifiers, None));
        patch.push((DataComponent::Equippable, None));
    }
    if let Ok(entry) = identity(id, true) {
        patch.push(entry);
    }
    if damage != 0 {
        patch.push(component(
            DataComponent::Damage,
            DamageImpl { damage }.to_dyn(),
        ));
    }
    patch.push(component(
        DataComponent::ItemModel,
        ItemModelImpl {
            id: RETIRED_MODEL.into(),
        }
        .to_dyn(),
    ));
    patch.push(component(
        DataComponent::CustomName,
        CustomNameImpl {
            name: TextComponent::text("Retired item"),
        }
        .to_dyn(),
    ));
    patch.push(component(
        DataComponent::Lore,
        LoreImpl {
            lines: vec![TextComponent::text("Kept until its definition returns")],
        }
        .to_dyn(),
    ));
    ItemStack::new_with_component(count, material, patch)
}

/// True when both stacks have the same material, count and component patch.
fn same_stack(left: &ItemStack, right: &ItemStack) -> bool {
    left.item_count == right.item_count && same_components(left, right)
}

fn same_components(left: &ItemStack, right: &ItemStack) -> bool {
    left.item.id == right.item.id
        && left.patch.len() == right.patch.len()
        && left.patch.iter().all(|(id, data)| {
            right.patch.iter().any(|(other, value)| {
                id == other
                    && match (data, value) {
                        (Some(a), Some(b)) => a.write_data() == b.write_data(),
                        (None, None) => true,
                        _ => false,
                    }
            })
        })
}

/// What a player did with a custom item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemActionKind {
    /// Right click.
    Use,
    /// Melee hit.
    Hit,
    /// Finished eating or drinking.
    Consume,
    /// Started wearing an armor piece.
    Equip,
}

/// Why the engine refused an interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The player lacks the definition's permission node.
    Permission,
    /// The item's cooldown group is still running.
    Cooldown,
    /// The definition is retired, unknown or malformed.
    Inert,
}

/// One allowed or refused interaction, in dispatch order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemEvent {
    /// Acting player.
    pub player: Uuid,
    /// Permanent item ID.
    pub item: ContentId,
    /// Editable key at the installed revision, absent for inert stacks.
    pub key: Option<Key>,
    /// The interaction.
    pub action: ItemActionKind,
    /// `None` when allowed.
    pub refused: Option<Refusal>,
}

/// Receives item events on the engine's network and tick tasks. A game host
/// subscribes here. Handlers must return quickly and must not block.
pub trait ItemListener: Send + Sync {
    /// Observe one decision after the engine has made it.
    fn on_item(&self, event: &ItemEvent);
}

/// Encode every definition off the tick thread before publishing a release.
/// Never advertise a registry if a Java component cannot be represented.
pub(crate) struct Installed {
    release: Option<ReleaseId>,
    registry: Arc<ItemRegistry>,
    templates: BTreeMap<ContentId, ItemStack>,
    by_key: BTreeMap<String, ContentId>,
    selectors: BTreeSet<String>,
}

impl Installed {
    pub(crate) fn prepare(
        release: Option<ReleaseId>,
        registry: Arc<ItemRegistry>,
        locale: &str,
    ) -> Result<Self, ItemError> {
        Self::prepare_only(release, registry, locale, |_| true)
    }

    /// Encode only the `wanted` definitions. Every other item stays unknown, so
    /// one that the engine cannot encode does not fail the ones in use.
    pub(crate) fn prepare_only(
        release: Option<ReleaseId>,
        registry: Arc<ItemRegistry>,
        locale: &str,
        wanted: impl Fn(ContentId) -> bool,
    ) -> Result<Self, ItemError> {
        let locale =
            atoll_content::rich_text::normalize_locale(locale).ok_or(StackError::InvalidLocale)?;
        let mut templates = BTreeMap::new();
        let mut by_key = BTreeMap::new();
        let mut selectors = BTreeSet::new();
        for item in registry.iter().filter(|item| wanted(item.id)) {
            let stack = registry.stack(item.id, 1, &locale)?;
            templates.insert(item.id, encode_inner(&registry, &locale, &stack, 0)?);
            by_key.insert(item.key.to_string(), item.id);
            // Items without a model reserve nothing: their stacks carry no
            // item_model, and vanilla stacks of the material stay usable.
            if let Some(model) = &item.item_model {
                selectors.insert(model.to_string());
            }
        }
        Ok(Self {
            release,
            registry,
            templates,
            by_key,
            selectors,
        })
    }

    pub(crate) fn game_id(&self, key: &str) -> Option<String> {
        self.by_key.get(key).map(ToString::to_string)
    }

    pub(crate) fn stack(&self, id: ContentId, count: u8) -> Result<ItemStack, StackError> {
        let template = self.templates.get(&id).ok_or(StackError::UnknownId)?;
        if count == 0 || count > template.get_max_stack_size() {
            return Err(StackError::Count);
        }
        Ok(template.copy_with_count(count))
    }

    /// Does showing this item depend on the resource pack? One without a
    /// model has the look of its material on every client.
    fn needs_pack(&self, id: ContentId) -> bool {
        self.registry
            .get(id)
            .is_none_or(|item| item.item_model.is_some())
    }

    /// Inventory and packet-only displays must use the gate of this socket.
    pub(crate) fn has_pack(&self, player: &Player) -> bool {
        player.world().server.upgrade().is_some_and(|server| {
            server.pack_channel.get().is_none()
                || self.release.is_some_and(|release| {
                    crate::packs::on_connection(&server, player)
                        .is_some_and(|gate| crate::packs::usable(&gate, release))
                })
        })
    }

    /// The release appearance and, for modeled items, its vanilla placeholder.
    pub(crate) fn display_stacks(&self, id: ContentId) -> Option<(ItemStack, Option<ItemStack>)> {
        let stack = self.stack(id, 1).ok()?;
        let waiting = if self.needs_pack(id) {
            let Classified::Custom { identity, .. } = classify(&stack) else {
                return None;
            };
            Some(awaiting_pack(&stack, identity))
        } else {
            None
        };
        Some((stack, waiting))
    }

    fn visible(&self, id: ContentId, server: &Server, player: Uuid) -> bool {
        !self.needs_pack(id)
            || server.pack_channel.get().is_none()
            || self.release.is_some_and(|release| {
                crate::packs::current(server, PlayerId(player))
                    .is_some_and(|gate| crate::packs::usable(&gate, release))
            })
    }

    fn matches(&self, identity: ItemIdentity, stack: &ItemStack) -> bool {
        self.canonical(identity, stack)
            .is_some_and(|expected| same_stack(&expected, stack))
    }

    // A full inventory can probe the same drop every tick. Compare the
    // borrowed template (including its identity and schema) before cloning
    // components or encoding them as NBT. Wear and loads take the usual path.
    fn unchanged_template(&self, id: ContentId, stack: &ItemStack) -> bool {
        self.templates.get(&id).is_some_and(|template| {
            stack.item_count > 0
                && stack.item_count <= template.get_max_stack_size()
                && template.are_items_and_components_equal(stack)
        })
    }

    /// The stack this release defines for a saved or held stack: the same ID
    /// and count, the template's components and the stack's valid wear and load.
    /// `None` when the definition is absent, incompatible or cannot hold
    /// the count or wear.
    fn canonical(&self, identity: ItemIdentity, stack: &ItemStack) -> Option<ItemStack> {
        self.registry
            .get(identity.id)
            .filter(|item| item.schema_version == identity.schema_version)?;
        let canonical = self.stack(identity.id, stack.item_count).ok()?;
        worn(loaded(canonical, stack), stack.get_damage())
    }
}

/// A refused event for a stack without a usable definition.
fn refusal(player: &Player, action: ItemActionKind, item: ContentId) -> ItemEvent {
    ItemEvent {
        player: player.gameprofile.id,
        item,
        key: None,
        action,
        refused: Some(Refusal::Inert),
    }
}

/// Definitions and listeners shared by the hook and the login handler.
#[derive(Default)]
pub(crate) struct ItemRuntime {
    registry: RwLock<Option<Arc<Installed>>>,
    listeners: Mutex<Vec<Arc<dyn ItemListener>>>,
    clicks: Clicks,
    /// An inventory may be waiting during login, before it appears in the
    /// server's player list. Never transfer its wait to a later connection.
    pending: Mutex<BTreeMap<Uuid, PendingRefresh>>,
}

struct PendingRefresh {
    connection: Weak<Player>,
    release: Option<ReleaseId>,
}

/// A use that passed every check, before its effects.
pub(crate) struct Accepted {
    event: ItemEvent,
    /// Cooldown group and ticks, if the definition has a cooldown.
    cooldown: Option<(String, i32)>,
    consumable: bool,
}

impl ItemRuntime {
    #[cfg(test)]
    pub(crate) fn set_test_release(&self, release: Installed) {
        *self
            .registry
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(release));
    }

    pub(crate) fn current(&self) -> Option<Arc<Installed>> {
        self.registry
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Engine stacks for `count` of an item, split at its stack limit. Empty
    /// without an installed release or for an item it does not have.
    pub(crate) fn stacks(&self, id: ContentId, count: u16) -> Vec<ItemStack> {
        let Some(installed) = self.current() else {
            return Vec::new();
        };
        let limit = installed
            .templates
            .get(&id)
            .map_or(1, ItemStack::get_max_stack_size)
            .max(1);
        let mut left = count;
        let mut stacks = Vec::new();
        while left > 0 {
            let part = left.min(u16::from(limit)) as u8;
            left -= u16::from(part);
            stacks.extend(installed.stack(id, part));
        }
        stacks
    }

    fn emit(&self, event: &ItemEvent) {
        let listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for listener in listeners {
            listener.on_item(event);
        }
    }

    /// Rebuild custom stacks from the registry. Active IDs become canonical,
    /// retired and unknown IDs become the fallback, malformed stacks stay.
    fn refresh(&self, player: &Arc<Player>, sync: bool) -> usize {
        let Some(active) = self.current() else {
            return 0;
        };
        let inventory = player.inventory();
        let mut changed = 0;
        // Login runs before admission. Read the gate from this socket once,
        // so a confirmation cannot divide one inventory into two revisions.
        let visible = active.has_pack(player);
        // A player can also take a modeled stack out of storage while
        // waiting for this pack, even if they started with empty hands.
        let waiting = !visible && active.release.is_some();
        for slot in 0..inventory.size() {
            changed += usize::from(inventory.update_stack(slot, &mut |stack| {
                let Classified::Custom { identity, .. } = classify(stack) else {
                    return false;
                };
                let canonical = match active.canonical(identity, stack) {
                    Some(canonical) if visible || !active.needs_pack(identity.id) => canonical,
                    Some(_) if !sync => awaiting_pack(stack, identity),
                    Some(_) => return false,
                    None => fallback(stack, identity),
                };
                if same_stack(&canonical, stack) {
                    return false;
                }
                *stack = canonical;
                true
            }));
        }
        if waiting || !sync {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    player.gameprofile.id,
                    PendingRefresh {
                        connection: Arc::downgrade(player),
                        release: waiting.then_some(active.release).flatten(),
                    },
                );
        }
        if sync && changed > 0 {
            player.sync_inventory_to_client();
        }
        changed
    }

    fn refresh_ready(&self, server: &Server) {
        let pending =
            std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner));
        if pending.is_empty() {
            return;
        }
        let Some(active) = self.current() else { return };
        let mut waiting = BTreeMap::new();
        for (uuid, entry) in pending {
            let Some(player) = entry.connection.upgrade().filter(|p| !p.client.closed()) else {
                continue;
            };
            if server
                .get_player_by_uuid(uuid)
                .is_some_and(|p| Arc::ptr_eq(&p, &player))
                && entry.release.is_none_or(|release| {
                    active.release != Some(release)
                        || crate::packs::on_connection(server, &player)
                            .is_some_and(|gate| crate::packs::usable(&gate, release))
                })
            {
                self.refresh(&player, true);
            } else {
                waiting.insert(uuid, entry);
            }
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        for (uuid, connection) in waiting {
            pending.entry(uuid).or_insert(connection);
        }
    }

    /// Decide one interaction of the engine hook and report it.
    fn decide(&self, player: &Player, action: &ItemAction, stack: &ItemStack) -> bool {
        let kind = match action {
            ItemAction::Use(_) | ItemAction::UseOnBlock(_) => ItemActionKind::Use,
            ItemAction::Attack(_) => ItemActionKind::Hit,
            ItemAction::Consume(_) => ItemActionKind::Consume,
            ItemAction::Equip(_) => ItemActionKind::Equip,
        };
        // Vanilla items too: the interact event of a use may name a custom
        // block, which must not swallow the throw of an ordinary pearl.
        if matches!(action, ItemAction::Use(_)) {
            self.clicks.seen_use(player);
        }
        let (identity, inert) = match classify(stack) {
            Classified::Vanilla => return !self.reserved_model(stack),
            // An Atoll marker without a valid identity never gets behavior.
            Classified::Malformed => return false,
            Classified::Custom { identity, inert } => (identity, inert),
        };
        // The second packet of one right click repeats no decision.
        let earlier = match action {
            ItemAction::Use(hand) => self.clicks.on_use(player, *hand, identity.id),
            _ => None,
        };
        if earlier == Some(Outcome::Done) {
            return false;
        }
        let consuming = match action {
            ItemAction::Consume(hand) => Some(*hand),
            _ => None,
        };
        let checked = if consuming
            .is_some_and(|hand| !same_stack(stack, &player.inventory().get_stack_in_hand(hand)))
        {
            Err(refusal(player, kind, identity.id))
        } else {
            let again = earlier == Some(Outcome::Accepted);
            self.check(self.current(), player, kind, identity, inert, stack, again)
        };
        if let ItemAction::UseOnBlock(hand) = action {
            let outcome = if checked.is_ok() {
                Outcome::Accepted
            } else {
                Outcome::Done
            };
            self.clicks.on_block(player, *hand, identity.id, outcome);
        }
        let accepted = match checked {
            Ok(accepted) => accepted,
            Err(event) => {
                self.emit(&event);
                return false;
            }
        };
        // The engine starts the cooldown of consumables when they finish. For
        // other uses it follows the carrier's own use, which a running
        // cooldown would block. A click on a block may still have that use
        // ahead of it, in its second packet. If nobody is eating by then, the
        // use alone starts the cooldown of a consumable.
        let meal = match action {
            ItemAction::Use(hand) if accepted.consumable => Some(*hand),
            _ => None,
        };
        if earlier.is_some() {
            if let (Some((group, _)), Some(hand)) = (&accepted.cooldown, meal) {
                self.clicks.may_eat(player, group, hand);
            }
            return true;
        }
        let on_block = matches!(action, ItemAction::UseOnBlock(_));
        if let Some((group, ticks)) = accepted.cooldown {
            self.clicks.note(player, group, ticks, on_block, meal);
        }
        self.emit(&accepted.event);
        // In match worlds the next hook is GamePlayers::use_item. Let it
        // observe the position and sequence before it stops the carrier.
        // Elsewhere this is the last hook before vanilla block handling.
        !on_block || player.world().player_policy.get().is_some()
    }

    /// Decide the use of a held stack on an entity and report it. An accepted
    /// use goes on to the entity with the carrier's own effect.
    fn decide_on_entity(&self, player: &Player, hand: Hand) -> bool {
        let stack = player.inventory().get_stack_in_hand(hand);
        let (identity, inert) = match classify(&stack) {
            Classified::Vanilla => return !self.reserved_model(&stack),
            Classified::Malformed => return false,
            Classified::Custom { identity, inert } => (identity, inert),
        };
        let kind = ItemActionKind::Use;
        let checked = self.check(self.current(), player, kind, identity, inert, &stack, false);
        let outcome = if checked.is_ok() {
            Outcome::Accepted
        } else {
            Outcome::Done
        };
        self.clicks.on_entity(player, hand, identity.id, outcome);
        match checked {
            Ok(accepted) => {
                if let Some((group, ticks)) = accepted.cooldown {
                    self.clicks.note(player, group, ticks, true, None);
                }
                self.emit(&accepted.event);
                true
            }
            Err(event) => {
                self.emit(&event);
                false
            }
        }
    }

    /// Check the complete stack, the pack, the permission and, for a use that
    /// is not `again` the same click, the cooldown. Reports and starts nothing.
    #[expect(clippy::too_many_arguments)]
    fn check(
        &self,
        active: Option<Arc<Installed>>,
        player: &Player,
        kind: ItemActionKind,
        identity: ItemIdentity,
        inert: bool,
        stack: &ItemStack,
        again: bool,
    ) -> Result<Accepted, ItemEvent> {
        let uuid = player.gameprofile.id;
        let mut event = refusal(player, kind, identity.id);
        let (Some(active), Some(server)) = (active, player.world().server.upgrade()) else {
            return Err(event);
        };
        let Some(item) = active.registry.get(identity.id).filter(|_| {
            !inert && active.matches(identity, stack) && active.visible(identity.id, &server, uuid)
        }) else {
            return Err(event);
        };
        event.key = Some(item.key.clone());
        if let Some(node) = &item.item.permission {
            let level: PermissionLvl = player.permission_lvl.load();
            let allowed = server.permission_manager.has_permission(&uuid, node, level);
            if !allowed {
                event.refused = Some(Refusal::Permission);
                return Err(event);
            }
        }
        let cooldown = item
            .patch
            .use_cooldown
            .as_ref()
            .filter(|_| kind == ItemActionKind::Use)
            .map(|cooldown| {
                // Cut off a started tick, as the engine does when it starts the
                // cooldown itself.
                let ticks = (cooldown.seconds * 20.0) as i32;
                let own = own_group(item.item_model.as_ref(), item.id);
                (cooldown_group(&item.patch, &own), ticks)
            });
        if let Some((group, _)) = &cooldown
            && !again
            && (player.is_on_cooldown(group) || self.clicks.noted(player, group))
        {
            event.refused = Some(Refusal::Cooldown);
            return Err(event);
        }
        event.refused = None;
        Ok(Accepted {
            event,
            cooldown,
            consumable: item.patch.consumable.is_some(),
        })
    }

    /// Check the use that places a block with the stack in `hand`. A refusal
    /// is reported here. Call [`Self::placed`] once the block is committed; a
    /// placement that fails is no use, so it reports and starts nothing.
    /// `fallback` defines the items of an engine without an item registry.
    pub(crate) fn placing(
        &self,
        fallback: &Arc<Installed>,
        player: &Player,
        hand: pumpkin_util::Hand,
        stack: &ItemStack,
    ) -> Option<Accepted> {
        let Classified::Custom { identity, inert } = classify(stack) else {
            return None;
        };
        // Whatever happens to the block, the click ends here.
        self.clicks
            .on_block(player, hand, identity.id, Outcome::Done);
        let active = self.current().unwrap_or_else(|| Arc::clone(fallback));
        let kind = ItemActionKind::Use;
        self.check(Some(active), player, kind, identity, inert, stack, false)
            .inspect_err(|event| self.emit(event))
            .ok()
    }

    /// Start the cooldown of a committed placement and report the use.
    pub(crate) fn placed(&self, player: &Player, accepted: Accepted) {
        if let Some((group, ticks)) = accepted.cooldown {
            player.start_cooldown(group, ticks);
        }
        self.emit(&accepted.event);
    }

    /// Whether the engine is handling a use without a block target. Its
    /// interact event may still name a block that the player looks at.
    pub(crate) fn is_untargeted_use(&self, player: &Player) -> bool {
        self.clicks.is_use(player)
    }

    fn reserved_model(&self, stack: &ItemStack) -> bool {
        stack
            .get_data_component::<ItemModelImpl>()
            .is_some_and(|model| {
                self.current()
                    .is_some_and(|release| release.selectors.contains(model.id.as_ref()))
            })
    }

    // A client could otherwise wrap a server-owned stack in a vanilla bundle
    // and extract it later. Bound both nesting and the total work per packet.
    fn creative_stack(&self, stack: &ItemStack, depth: usize, remaining: &mut usize) -> bool {
        use pumpkin_data::data_component_impl::{
            BundleContentsImpl, ContainerImpl, UseRemainderImpl,
        };

        if depth > 16
            || *remaining == 0
            || classify(stack) != Classified::Vanilla
            || self.reserved_model(stack)
        {
            return false;
        }
        *remaining -= 1;
        let mut allowed = |child: &ItemStack| self.creative_stack(child, depth + 1, remaining);
        stack
            .get_data_component::<BundleContentsImpl>()
            .is_none_or(|bundle| bundle.items.iter().all(&mut allowed))
            && stack
                .get_data_component::<ContainerImpl>()
                .is_none_or(|container| container.items.iter().all(|(_, child)| allowed(child)))
            && stack
                .get_data_component::<UseRemainderImpl>()
                .and_then(|component| component.remainder.as_ref())
                .is_none_or(allowed)
    }
}

struct Hook(Arc<ItemRuntime>);

impl ItemHook for Hook {
    fn allow(&self, player: &Player, action: &ItemAction, stack: &ItemStack) -> bool {
        self.0.decide(player, action, stack)
    }

    fn allow_creative(&self, stack: &ItemStack) -> bool {
        // Even a perfect copy is not authority to mint a second stack.
        self.0.creative_stack(stack, 0, &mut 1024)
    }

    fn refresh_owned(&self, player: &Player, stack: &mut ItemStack) -> bool {
        let Classified::Custom { identity, .. } = classify(stack) else {
            return false;
        };
        let Some(active) = self.0.current() else {
            return false;
        };
        let visible = !active.needs_pack(identity.id) || active.has_pack(player);
        if visible && active.unchanged_template(identity.id, stack) {
            return false;
        }
        let current = active
            .canonical(identity, stack)
            .filter(|_| visible)
            .unwrap_or_else(|| fallback(stack, identity));
        if same_stack(stack, &current) {
            return false;
        }
        *stack = current;
        true
    }

    fn keep_worn(&self, stack: &ItemStack) -> bool {
        let Classified::Custom {
            identity,
            inert: true,
        } = classify(stack)
        else {
            return false;
        };
        same_stack(stack, &fallback(stack, identity))
            || same_stack(stack, &awaiting_pack(stack, identity))
    }

    fn allow_move(&self, stack: &ItemStack) -> bool {
        match classify(stack) {
            Classified::Vanilla => !self.0.reserved_model(stack),
            // Its menu answers the click and never lets the icon move.
            Classified::Malformed => is_icon(stack),
            Classified::Custom {
                identity,
                inert: true,
            } => same_stack(&fallback(stack, identity), stack),
            Classified::Custom {
                identity,
                inert: false,
            } => self
                .0
                .current()
                .is_some_and(|active| active.matches(identity, stack)),
        }
    }

    fn reserved(&self, stack: &ItemStack) -> bool {
        classify(stack) != Classified::Vanilla || self.0.reserved_model(stack)
    }
}

/// Show the acting client what it really holds, in case it predicted a change.
pub(crate) fn show_held(player: &Player, hand: Hand) {
    let ClientPlatform::Java(client) = player.client.as_ref() else {
        return;
    };
    let inventory = player.inventory();
    let slot = match hand {
        Hand::Right => i32::from(inventory.get_selected_slot()),
        Hand::Left => PlayerInventory::OFF_HAND_SLOT as i32,
    };
    let held = ItemStackSerializer::from(inventory.get_stack_in_hand(hand));
    client.try_send_packet(&CSetPlayerInventory::new(slot.into(), &held));
}

/// Right clicks on entities. The item hook of the engine does not cover them,
/// but the pinned protocol always names the hand and a position on the entity,
/// so this event sees every one before the entity or the item reacts. Actors
/// of the host are no entities of the engine and never get here.
struct OnEntity(Arc<ItemRuntime>);

impl EventRwHandler<PlayerInteractAtEntityEvent> for OnEntity {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractAtEntityEvent,
    ) -> BoxFuture<'a, ()> {
        let hand = if event.hand == 0 {
            Hand::Right
        } else {
            Hand::Left
        };
        if !self.0.decide_on_entity(&event.player, hand) {
            event.cancelled = true;
            show_held(&event.player, hand);
        }
        Box::pin(std::future::ready(()))
    }
}

struct Login(Arc<ItemRuntime>);

impl EventRwHandler<PlayerLoginEvent> for Login {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerLoginEvent,
    ) -> BoxFuture<'a, ()> {
        // Login runs after loading player data, before the first inventory sync.
        self.0.refresh(&event.player, false);
        Box::pin(std::future::ready(()))
    }
}

/// Install the hook and join refresh once per server.
pub(crate) fn install(server: &Arc<Server>) -> Arc<ItemRuntime> {
    let runtime = Arc::<ItemRuntime>::default();
    if server
        .item_hook
        .set(Arc::new(Hook(Arc::clone(&runtime))))
        .is_ok()
    {
        server.plugin_manager.register_blocking(
            Arc::new(Login(Arc::clone(&runtime))),
            EventPriority::Highest,
            None,
        );
        server.plugin_manager.register_blocking(
            Arc::new(OnEntity(Arc::clone(&runtime))),
            EventPriority::Highest,
            None,
        );
        server.plugin_manager.register_blocking(
            Arc::new(TickEnd(Arc::clone(&runtime))),
            EventPriority::Normal,
            None,
        );
    }
    runtime
}

/// One delivered stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// Recipient.
    pub player: Uuid,
    /// Permanent item ID.
    pub item: ContentId,
    /// Items delivered.
    pub count: u8,
    /// The stack exactly as sent to the client.
    pub stack: SlotStack,
}

/// Item templates already checked and encoded for the engine. Building them
/// may be expensive and belongs on the preparation worker.
pub struct PreparedItems(Arc<Installed>);

impl PreparedItems {
    /// With no Java build the release has no items. Retire held stacks even
    /// when the last item was deleted.
    pub fn prepare(
        release: Option<ReleaseId>,
        registry: Option<Arc<ItemRegistry>>,
        locale: &str,
    ) -> Result<Self, ItemError> {
        let registry = match registry {
            Some(registry) => registry,
            None => Arc::new(
                ItemRegistry::compile(&Default::default(), &BTreeMap::new())
                    .map_err(|_| ItemError::NoRegistry)?,
            ),
        };
        Installed::prepare(release, registry, locale)
            .map(Arc::new)
            .map(Self)
    }
}

impl RunningEngine {
    /// Return the infallible part of an item switch for the host's single
    /// pre-simulation command. Keep listeners and pending cooldowns.
    pub fn switch_items(&self, items: PreparedItems) -> impl FnOnce() -> usize + Send + 'static {
        let runtime = Arc::clone(&self.items);
        let server = Arc::clone(&self.server);
        move || {
            *runtime
                .registry
                .write()
                .unwrap_or_else(PoisonError::into_inner) = Some(items.0);
            // A login may be between loading its inventory and entering the
            // player list. Its pending check must survive this boundary.
            let mut refreshed = 0;
            server.for_each_player(|player| refreshed += runtime.refresh(player, true));
            refreshed
        }
    }

    /// Switch to a release's item registry at the next tick boundary and
    /// refresh every online inventory. `locale` renders names and lore.
    pub async fn install_items(
        &self,
        registry: Arc<ItemRegistry>,
        locale: &str,
    ) -> Result<usize, ItemError> {
        self.install_item_release(None, registry, locale).await
    }

    /// Install a pinned release. Forwarded players require a matching,
    /// proxy-confirmed base pack before a grant or action is allowed. A
    /// release without a Java build still installs an empty registry.
    pub async fn install_item_release(
        &self,
        release: Option<ReleaseId>,
        registry: impl Into<Option<Arc<ItemRegistry>>>,
        locale: &str,
    ) -> Result<usize, ItemError> {
        let locale = locale.to_owned();
        let registry = registry.into();
        let installed =
            tokio::task::spawn_blocking(move || PreparedItems::prepare(release, registry, &locale))
                .await
                .map_err(|_| ItemError::Unavailable)??;
        let switch = self.switch_items(installed);
        let receipt = self
            .commands()
            .try_enqueue(move |_| switch())
            .map_err(|_| ItemError::Unavailable)?;
        Ok(receipt.wait().await.map_err(|_| ItemError::Unavailable)?.1)
    }

    /// The registry this engine renders and enforces, if any.
    pub fn item_registry(&self) -> Option<Arc<ItemRegistry>> {
        self.items
            .current()
            .map(|release| Arc::clone(&release.registry))
    }

    /// Subscribe to item events. Listeners stay for the engine's lifetime.
    pub fn subscribe_items(&self, listener: Arc<dyn ItemListener>) {
        self.items
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(listener);
    }

    /// Grant or revoke one permission node for a player on this instance.
    pub fn set_player_permission(&self, player: Uuid, node: &str, allowed: bool) {
        self.server
            .permission_manager
            .set_permission(player, node, allowed);
    }

    /// A handle that delivers several stacks at once.
    pub fn item_giver(&self) -> ItemGiver {
        ItemGiver {
            items: Arc::clone(&self.items),
            server: Arc::downgrade(&self.server),
            commands: self.commands(),
        }
    }

    /// Give a stack to an online player at the next tick boundary. The whole
    /// stack lands in the inventory, or nothing changes.
    pub async fn give_item(
        &self,
        player: Uuid,
        id: ContentId,
        count: u8,
    ) -> Result<Delivery, ItemError> {
        let release = self.items.current().ok_or(ItemError::NoRegistry)?;
        let stack = release.stack(id, count)?;
        let described = atoll_wire::items::describe(&stack).ok_or(ItemError::Unavailable)?;
        let runtime = Arc::clone(&self.items);
        let server = Arc::clone(&self.server);
        let receipt = self
            .commands()
            .try_enqueue(move |_| {
                // A release switch may already be ahead of this command.
                let active = runtime.current().ok_or(ItemError::NoRegistry)?;
                if !Arc::ptr_eq(&release, &active) {
                    return Err(ItemError::Unavailable);
                }
                let online = server
                    .get_player_by_uuid(player)
                    .ok_or(ItemError::Offline)?;
                if !active.visible(id, &server, player) {
                    return Err(ItemError::PackUnavailable);
                }
                // Reserve and replace one empty slot under the same lock.
                let mut slots = delivery_slots(&online)?;
                let slot = slots
                    .iter_mut()
                    .find(|old| old.is_empty())
                    .ok_or(ItemError::InventoryFull)?;
                *slot = stack;
                drop(slots);
                online.sync_inventory_to_client();
                Ok(())
            })
            .map_err(|_| ItemError::Unavailable)?;
        receipt
            .wait()
            .await
            .map_err(|_| ItemError::Unavailable)?
            .1?;
        Ok(Delivery {
            player,
            item: id,
            count,
            stack: described,
        })
    }

    /// Describe the canonical stack for an ID as this engine would send it.
    pub fn describe_item(&self, id: ContentId, count: u8) -> Result<SlotStack, ItemError> {
        let release = self.items.current().ok_or(ItemError::NoRegistry)?;
        let stack = release.stack(id, count)?;
        atoll_wire::items::describe(&stack).ok_or(ItemError::Unavailable)
    }

    /// The position and complete stack of every item entity in the loaded
    /// worlds, vanilla or custom, for inspection tools and tests.
    pub fn item_entities(&self) -> Vec<([f64; 3], SlotStack)> {
        let mut found = Vec::new();
        for world in self.server.worlds.load().iter() {
            for entity in world.entities.load().iter() {
                if let Some(item) = entity.get_item_entity() {
                    let stack = item
                        .get_item_stack()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    let at = entity.get_entity().pos.load();
                    found.extend(
                        atoll_wire::items::describe(&stack)
                            .map(|stack| ([at.x, at.y, at.z], stack)),
                    );
                }
            }
        }
        found
    }

    /// Describe every non-empty slot of an online player's inventory.
    pub fn inventory(&self, player: Uuid) -> Result<BTreeMap<usize, SlotStack>, ItemError> {
        let online = self
            .server
            .get_player_by_uuid(player)
            .ok_or(ItemError::Offline)?;
        let inventory = online.inventory();
        Ok((0..inventory.size())
            .filter_map(|slot| {
                Some((
                    slot,
                    atoll_wire::items::describe(&inventory.get_stack(slot))?,
                ))
            })
            .collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod pack_tests {
    use serde_json::json;

    use super::*;
    use crate::{Distro, Engine, EngineConfig, EngineError};

    #[test]
    fn a_kit_round_trips_the_release_identity_and_refuses_missing_or_oversized_stacks() {
        let id = ContentId::generate();
        let set = serde_json::from_value(json!({
            "entries": [{"id": id, "key": "hall:mask", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Mask"}], "material": "minecraft:paper",
                    "components": {"max_stack_size": 1, "equippable": {"slot": "head"}}
                }}}]
        }))
        .unwrap();
        let registry = Arc::new(ItemRegistry::compile(&set, &BTreeMap::new()).unwrap());
        let release = Installed::prepare(None, registry, "en").unwrap();
        let name = release.game_id("hall:mask").unwrap();
        let stack = game_stack(Some(&release), &name, 1).unwrap();
        assert!(same_stack(&stack, &release.stack(id, 1).unwrap()));
        assert!(release.unchanged_template(id, &stack));
        assert!(!release.unchanged_template(id, &stack.copy_with_count(2)));
        assert_eq!(game_item_name(&stack), Some(id.to_string()));
        assert!(game_stack(Some(&release), &name, 2).is_none());
        assert!(game_stack(None, &name, 1).is_none());
        let plain = game_stack(None, "minecraft:paper", 5).unwrap();
        assert_eq!(game_item_name(&plain).as_deref(), Some("minecraft:paper"));
    }

    #[test]
    fn deleting_the_last_item_preserves_identity_and_wear_until_restore() {
        let id = ContentId::generate();
        let set = serde_json::from_value(json!({
            "entries": [{"id": id, "key": "demo:blade", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Blade"}], "material": "minecraft:iron_sword"}}}]
        }))
        .unwrap();
        let registry = Arc::new(ItemRegistry::compile(&set, &BTreeMap::new()).unwrap());
        let old = PreparedItems::prepare(Some(ReleaseId::generate()), Some(registry), "en")
            .unwrap()
            .0;
        let stack = worn(old.stack(id, 1).unwrap(), 9).unwrap();
        let identity = ItemIdentity {
            id,
            schema_version: 1,
        };
        let deleted = PreparedItems::prepare(Some(ReleaseId::generate()), None, "en")
            .unwrap()
            .0;
        assert!(deleted.canonical(identity, &stack).is_none());
        let saved = fallback(&stack, identity);
        assert!(!old.unchanged_template(id, &stack));
        assert!(!old.unchanged_template(id, &saved));
        assert_eq!(
            classify(&saved),
            Classified::Custom {
                identity,
                inert: true
            }
        );
        assert!(same_stack(&saved, &fallback(&saved, identity)));
        assert!(!old.matches(identity, &saved));
        assert!(same_stack(
            &stack,
            &old.canonical(identity, &saved).unwrap()
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_item_without_a_model_is_usable_without_the_pack() -> Result<(), EngineError> {
        let (plain, modeled) = (ContentId::generate(), ContentId::generate());
        let set: atoll_content::ContentSet = serde_json::from_value(json!({
            "assets": {"demo:coin.json": "a".repeat(64)},
            "entries": [
                {"id": plain, "key": "demo:blade", "schema_version": 1,
                    "definition": {"kind": "item", "data": {
                        "display_name": [{"text": "Blade"}], "material": "minecraft:iron_sword"}}},
                {"id": modeled, "key": "demo:coin", "schema_version": 1,
                    "definition": {"kind": "item", "data": {
                        "display_name": [{"text": "Coin"}], "material": "minecraft:paper",
                        "model": {"path": "demo:coin.json", "hash": "a".repeat(64)}}}},
            ]
        }))
        .unwrap();
        let selectors = BTreeMap::from([(modeled, "demo:coin".parse().unwrap())]);
        let registry = Arc::new(ItemRegistry::compile(&set, &selectors).unwrap());
        let active = Installed::prepare(Some(ReleaseId::generate()), registry, "en").unwrap();
        let saved = active.stack(modeled, 1).unwrap();
        let id = ItemIdentity {
            id: modeled,
            schema_version: 1,
        };
        let (shown, waiting) = active.display_stacks(modeled).unwrap();
        assert!(same_stack(&saved, &shown));
        assert!(active.display_stacks(plain).unwrap().1.is_none());
        assert!(active.display_stacks(ContentId::generate()).is_none());
        let held = waiting.unwrap();
        assert!(same_stack(&held, &awaiting_pack(&saved, id)));
        assert_eq!(
            classify(&held),
            Classified::Custom {
                identity: id,
                inert: true
            }
        );
        assert!(!active.matches(id, &held));
        let wire = atoll_wire::items::describe(&held).unwrap();
        assert!(
            wire.component("minecraft:item_model")
                .is_some_and(|model| model.contains(RETIRED_MODEL))
        );
        assert!(
            wire.component("minecraft:custom_name")
                .is_some_and(|name| name.contains("Waiting for resource pack"))
        );
        assert!(same_stack(&saved, &active.canonical(id, &held).unwrap()));
        let data = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            port: 0,
            online_mode: false,
            data_dir: data.path().to_owned(),
            ..Distro::Lobby.settings()
        })
        .await?;
        let player = Uuid::from_u128(1);
        // A direct server has no pack gate.
        assert!(active.visible(modeled, &engine.server, player));
        // Behind the proxy this player has no usable pack.
        crate::packs::install(&engine.server)?;
        assert!(!active.visible(modeled, &engine.server, player));
        assert!(active.visible(plain, &engine.server, player));
        // An unknown ID is never usable by accident.
        assert!(!active.visible(ContentId::generate(), &engine.server, player));
        engine.shutdown().await
    }
}
