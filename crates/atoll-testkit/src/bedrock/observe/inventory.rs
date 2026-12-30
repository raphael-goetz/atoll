use std::{collections::BTreeMap, sync::Arc};

use super::{Error, Event, Reader, Result, State, Window, block_pos};

/// One server-supplied stack descriptor, kept intact for subsequent interactions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    /// Runtime item ID. Look it up in [`State::item_names`].
    pub id: i16,
    /// Number of items in the stack.
    pub count: u16,
    /// Auxiliary value, for variants such as wool colors.
    pub aux: u32,
    /// Network stack identifier if the server issued one.
    pub net_id: Option<i32>,
    /// Runtime block state for placeable items.
    pub block_id: u32,
    /// Display name supplied by the server, including Bedrock formatting.
    pub display_name: Option<String>,
    /// Additional text lines in display order.
    pub lore: Vec<String>,
    /// Complete encoded descriptor, including optional user data.
    pub raw: Vec<u8>,
}

impl Item {
    pub(super) fn read(input: &mut Reader<'_>) -> Result<Self> {
        let start = input.remaining();
        let id = input.i16()?;
        let count = input.u16()?;
        let aux = input.var()?;
        let net_id = input.bool()?.then(|| input.signed()).transpose()?;
        let block_id = input.var()?;
        let (display_name, lore) = display(input.bytes()?)?;
        let raw = start[..start.len() - input.remaining().len()].to_vec();
        Ok(Self {
            id,
            count,
            aux,
            net_id,
            block_id,
            display_name,
            lore,
            raw,
        })
    }
}

fn display(extra: &[u8]) -> Result<(Option<String>, Vec<String>)> {
    let mut name = None;
    let mut lore = Vec::new();
    if let Some(bytes) = extra.strip_prefix(&[255, 255, 1, 10, 0]) {
        let mut input = Reader::new(bytes);
        loop {
            let tag = input.byte()?;
            if tag == 0 {
                break;
            }
            if input.bytes()? != b"display" || tag != 10 {
                skip_value(&mut input, tag, 1)?;
                continue;
            }
            loop {
                let field = input.byte()?;
                if field == 0 {
                    break;
                }
                match (field, input.bytes()?) {
                    (8, b"Name") => name = Some(input.string()?),
                    (9, b"Lore") => {
                        let element = input.byte()?;
                        for _ in 0..input.signed()? {
                            if element != 8 || lore.len() >= 256 {
                                return Err(Error::Invalid("invalid item lore"));
                            }
                            lore.push(input.string()?);
                        }
                    }
                    _ => skip_value(&mut input, field, 2)?,
                }
            }
        }
    }
    Ok((name, lore))
}

/// A shaped or shapeless entry in the server's recipe book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    /// Recipe identifier.
    pub name: String,
    /// Workstation that can make this recipe.
    pub station: String,
    /// Runtime item IDs with quantities.
    pub outputs: Vec<(i16, u16)>,
}

impl State {
    /// Main inventory in Bedrock slot order, hotbar first. Empty until synchronized.
    pub fn inventory(&self) -> &[Item] {
        self.containers.get(&0).map_or(&[], Vec::as_slice)
    }

    /// The item identifier received from this server, if known.
    pub fn item_name(&self, item: &Item) -> Option<&str> {
        self.item_names.get(&item.id).map(String::as_str)
    }

    pub(in crate::bedrock) fn held(&self, slot: u8) -> Vec<u8> {
        self.inventory()
            .get(usize::from(slot))
            .filter(|item| !item.raw.is_empty())
            .map_or_else(|| vec![0; 8], |item| item.raw.clone())
    }

    pub(super) fn observe_inventory(
        &mut self,
        id: u32,
        input: &mut Reader<'_>,
    ) -> Result<Option<Event>> {
        let event = match id {
            46 => {
                let window = Window {
                    id: input.byte()?,
                    kind: input.byte()?,
                    position: block_pos(input)?,
                };
                self.stack_ids.clear();
                self.window = Some(window);
                Event::Window(self.window)
            }
            47 => {
                let id = input.byte()?;
                if self.window.is_none_or(|open| open.id != id) {
                    return Ok(None);
                }
                self.stack_ids.clear();
                self.window = None;
                if id != 0 {
                    self.containers.remove(&u32::from(id));
                }
                Event::Window(None)
            }
            48 => {
                let selected = input.var()?;
                if input.byte()? != 0 || !input.bool()? {
                    return Ok(None);
                }
                self.selected =
                    u8::try_from(selected).map_err(|_| Error::Invalid("invalid hotbar slot"))?;
                Event::Selected(self.selected)
            }
            49 => {
                let container = container_id(input)?;
                let count = input.var()?;
                if count > 4096 {
                    return Err(Error::Invalid("too many inventory slots"));
                }
                let items = (0..count)
                    .map(|_| Item::read(input))
                    .collect::<Result<Vec<_>>>()?;
                container_name(input)?;
                Item::read(input)?; // storage item
                self.containers.insert(container, items);
                Event::Inventory(container)
            }
            50 => {
                let container = container_id(input)?;
                let slot = input.var()? as usize;
                if slot >= 4096 {
                    return Err(Error::Invalid("inventory slot out of range"));
                }
                if input.bool()? {
                    container_name(input)?;
                }
                if input.bool()? {
                    Item::read(input)?;
                }
                let item = Item::read(input)?;
                let items = self.containers.entry(container).or_default();
                if slot >= items.len() {
                    items.resize_with(slot + 1, Item::default);
                }
                items[slot] = item;
                Event::Inventory(container)
            }
            52 => {
                let mut recipes = BTreeMap::new();
                // Shaped and shapeless are separate arrays. Remaining sections
                // include smithing and brewing, which do not use the grid.
                for shaped in [true, false] {
                    for _ in 0..input.var()? {
                        let (id, recipe) = recipe(input, shaped)?;
                        recipes.insert(id, recipe);
                    }
                }
                if input.remaining().last() == Some(&0) {
                    Arc::make_mut(&mut self.recipes).extend(recipes);
                } else {
                    self.recipes = Arc::new(recipes);
                }
                return Ok(None);
            }
            148 => {
                let mut answers = Vec::new();
                for _ in 0..input.var()? {
                    let result = input.byte()?;
                    answers.push((input.signed()?, result));
                    if !input.bool()? {
                        continue;
                    }
                    for _ in 0..input.var()? {
                        let name = container_name(input)?;
                        for _ in 0..input.var()? {
                            input.byte()?; // requested slot
                            let slot = input.byte()?;
                            input.byte()?; // amount
                            let net_id = if input.bool()? { input.signed()? } else { 0 };
                            input.bytes()?; // custom name
                            input.bytes()?; // filtered name
                            input.signed()?; // durability correction
                            if result == 0 {
                                self.stack_ids.insert((name, slot), net_id);
                            }
                        }
                    }
                }
                Event::StackResponse(answers)
            }
            162 => {
                let mut names = BTreeMap::new();
                for _ in 0..input.var()? {
                    let name = input.string()?;
                    let id = input.i16()?;
                    input.bool()?; // component based
                    input.signed()?; // item version
                    skip_nbt(input)?;
                    names.insert(id, name);
                }
                self.item_names = Arc::new(names);
                return Ok(None);
            }
            _ => return Ok(None),
        };
        Ok(Some(event))
    }
}

fn container_id(input: &mut Reader<'_>) -> Result<u32> {
    let id = input.var()?;
    if id > 255 {
        return Err(Error::Invalid("container ID out of range"));
    }
    Ok(id)
}

fn container_name(input: &mut Reader<'_>) -> Result<u8> {
    let name = input.byte()?;
    if input.bool()? {
        input.u32()?;
    }
    Ok(name)
}

fn ingredients(input: &mut Reader<'_>) -> Result<()> {
    for _ in 0..input.var()? {
        match input.var()? {
            0 => {}
            1 => {
                input.bytes()?; // name or item tag
                input.bytes()?; // identifier
            }
            _ => return Err(Error::Invalid("unknown recipe ingredient")),
        }
        input.signed()?; // metadata
        input.signed()?; // quantity
    }
    Ok(())
}

fn recipe(input: &mut Reader<'_>, shaped: bool) -> Result<(u32, Recipe)> {
    let name = input.string()?;
    if shaped {
        input.signed()?;
        input.signed()?;
    }
    ingredients(input)?;
    let mut outputs = Vec::new();
    for _ in 0..input.var()? {
        let item =
            i16::try_from(input.signed()?).map_err(|_| Error::Invalid("invalid recipe output"))?;
        if item == 0 {
            continue;
        }
        outputs.push((item, input.u16()?));
        input.var()?; // auxiliary data
        input.signed()?; // block runtime ID
        input.bytes()?; // user data
    }
    input.take(16)?; // recipe UUID
    let station = input.string()?;
    input.signed()?; // priority
    if shaped {
        input.bool()?;
    } // symmetry
    if input.bool()? {
        input.signed()?; // unlock context
        if input.bool()? {
            ingredients(input)?;
        }
    }
    Ok((
        input.var()?,
        Recipe {
            name,
            station,
            outputs,
        },
    ))
}

// Continue from the weather fields of the StartGame sent by our engine.
pub(super) fn blocks(input: &mut Reader<'_>) -> Result<BTreeMap<String, Vec<u8>>> {
    input.take(3)?;
    input.signed()?;
    input.signed()?;
    input.take(2)?;
    for _ in 0..input.var()? {
        input.bytes()?;
        input.bool()?;
        match input.var()? {
            0 => {}
            1 => {
                input.bool()?;
            }
            2 => {
                input.var()?;
            }
            3 => {
                input.f32()?;
            }
            _ => return Err(Error::Invalid("unknown game rule")),
        }
    }
    for _ in 0..input.u32()? {
        input.bytes()?;
        input.bool()?;
    }
    input.take(18)?; // toggled, chest, map, permission, distance and ten flags
    input.bytes()?; // game version
    input.take(9)?;
    input.bytes()?;
    input.bytes()?;
    input.take(3)?;
    input.signed()?;
    input.bool()?;
    input.bytes()?;
    input.bytes()?;
    input.bytes()?;
    input.bool()?;
    input.signed()?;
    input.take(9)?;
    input.signed()?;
    let mut blocks = BTreeMap::new();
    for _ in 0..input.var()? {
        let name = input.string()?;
        let start = input.remaining();
        skip_nbt(input)?;
        blocks.insert(
            name,
            start[..start.len() - input.remaining().len()].to_vec(),
        );
    }
    Ok(blocks)
}

pub(super) fn actor_names(input: &mut Reader<'_>) -> Result<BTreeMap<i32, String>> {
    if input.byte()? != 10
        || !input.bytes()?.is_empty()
        || input.byte()? != 9
        || input.bytes()? != b"idlist"
        || input.byte()? != 10
    {
        return Err(Error::Invalid("invalid actor list"));
    }
    let mut actors = BTreeMap::new();
    for _ in 0..input.signed()? {
        let (mut name, mut id) = (None, None);
        loop {
            let tag = input.byte()?;
            if tag == 0 {
                break;
            }
            match (tag, input.bytes()?) {
                (8, b"id") => name = Some(input.string()?),
                (3, b"rid") => id = Some(input.signed()?),
                _ => skip_value(input, tag, 1)?,
            }
        }
        if let (Some(id), Some(name)) = (id, name) {
            actors.insert(id, name);
        }
    }
    Ok(actors)
}

// Definition components have no byte length. Traverse network NBT without
// allocating tags or trusting a count to reserve memory.
pub(super) fn skip_nbt(input: &mut Reader<'_>) -> Result<()> {
    if input.byte()? != 10 {
        return Err(Error::Invalid("expected a compound"));
    }
    input.bytes()?;
    skip_value(input, 10, 0)
}

fn skip_value(input: &mut Reader<'_>, tag: u8, depth: u8) -> Result<()> {
    if depth > 64 {
        return Err(Error::Invalid("item components nested too deeply"));
    }
    match tag {
        1 => {
            input.take(1)?;
        }
        2 => {
            input.take(2)?;
        }
        3 => {
            input.signed()?;
        }
        4 => {
            input.signed_long()?;
        }
        5 => {
            input.take(4)?;
        }
        6 => {
            input.take(8)?;
        }
        8 => {
            input.bytes()?;
        }
        7 | 9 | 11 | 12 => {
            let element = match tag {
                7 => 1,
                11 => 3,
                12 => 4,
                _ => input.byte()?,
            };
            let count = usize::try_from(input.signed()?)
                .map_err(|_| Error::Invalid("negative NBT length"))?;
            if element == 1 {
                input.take(count)?;
            } else {
                for _ in 0..count {
                    skip_value(input, element, depth + 1)?;
                }
            }
        }
        10 => loop {
            let element = input.byte()?;
            if element == 0 {
                break;
            }
            input.bytes()?;
            skip_value(input, element, depth + 1)?;
        },
        _ => return Err(Error::Invalid("unknown NBT type")),
    }
    Ok(())
}
