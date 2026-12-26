//! Bounded, borrowed view of a Java NBT document. Names and strings stay in
//! their original modified UTF-8 bytes unless a modeled field needs text.

use std::{collections::BTreeMap, ops::Range};

use super::{ChunkError, MAX_NBT_BYTES, Result, invalid};

const MAX_DEPTH: usize = 64;
/// For documents that a person can write in one file, such as a schematic.
pub(super) const MAX_TAGS: usize = 262_144;
/// For one chunk of our own saves. Seventy chests of filled shulker boxes pass
/// the smaller limit, and a chunk that a builder filled must stay saveable. A
/// crafted chunk of this size needs about 1 GB of memory, so a world from
/// outside gets the smaller limit.
pub(super) const MAX_CHUNK_TAGS: usize = 2_097_152;

pub(super) struct Compound<'a> {
    pub(super) fields: BTreeMap<&'a [u8], Field<'a>>,
    pub(super) span: Range<usize>,
}

pub(super) struct Field<'a> {
    pub(super) value: Tag<'a>,
    pub(super) span: Range<usize>,
}

pub(super) enum Tag<'a> {
    Integral(i64),
    Short(i16),
    Int(i32),
    Float(f32),
    Double(f64),
    Bytes(&'a [u8]),
    Text(&'a [u8]),
    List(u8, Vec<Self>),
    Compound(Compound<'a>),
    Ints(&'a [u8]),
    Longs(&'a [u8]),
}

impl<'a> Compound<'a> {
    pub(super) fn get(&self, key: &str) -> Option<&Tag<'a>> {
        self.fields.get(key.as_bytes()).map(|field| &field.value)
    }

    pub(super) fn int(&self, key: &str) -> Result<Option<i32>> {
        match self.get(key) {
            None => Ok(None),
            Some(Tag::Int(n)) => Ok(Some(*n)),
            _ => Err(invalid(key, "expected an int")),
        }
    }

    pub(super) fn child(&self, key: &str) -> Result<Option<&Compound<'a>>> {
        self.get(key).map(|tag| tag.compound(key)).transpose()
    }

    pub(super) fn text(&self, key: &str) -> Result<Option<&str>> {
        self.get(key).map(|tag| tag.text(key)).transpose()
    }

    pub(super) fn list(&self, key: &str, kind: u8) -> Result<&[Tag<'a>]> {
        match self.get(key) {
            None | Some(Tag::List(0, _)) => Ok(&[]),
            Some(Tag::List(id, entries)) if *id == kind => Ok(entries),
            _ => Err(invalid(key, "unexpected list type")),
        }
    }
}

impl<'a> Tag<'a> {
    pub(super) fn compound(&self, path: &str) -> Result<&Compound<'a>> {
        match self {
            Self::Compound(compound) => Ok(compound),
            _ => Err(invalid(path, "expected a compound")),
        }
    }

    pub(super) fn text(&self, path: &str) -> Result<&str> {
        match self {
            Self::Text(bytes) if !bytes.is_empty() => {
                str::from_utf8(bytes).map_err(|_| invalid(path, "invalid identifier"))
            }
            _ => Err(invalid(path, "expected a nonempty string")),
        }
    }
}

/// Take every field out whose name starts with `prefix`, at any depth.
/// `None` if there is none. All other bytes stay as they are, because a
/// compound carries no length.
pub(super) fn without(
    data: &[u8],
    named: bool,
    tags: usize,
    prefix: &[u8],
) -> Result<Option<Vec<u8>>> {
    fn collect(tag: &Tag<'_>, prefix: &[u8], cuts: &mut Vec<Range<usize>>) {
        match tag {
            Tag::Compound(compound) => fields(compound, prefix, cuts),
            Tag::List(_, entries) => {
                for entry in entries {
                    collect(entry, prefix, cuts);
                }
            }
            _ => {}
        }
    }
    fn fields(compound: &Compound<'_>, prefix: &[u8], cuts: &mut Vec<Range<usize>>) {
        for (name, field) in &compound.fields {
            if name.starts_with(prefix) {
                // The type, the length of the name and the name come first.
                let head = name.len() + 3;
                cuts.push(field.span.start.saturating_sub(head)..field.span.end);
            } else {
                collect(&field.value, prefix, cuts);
            }
        }
    }
    // Most documents have none, and a search costs less than reading them.
    if !data.windows(prefix.len()).any(|part| part == prefix) {
        return Ok(None);
    }
    let mut cuts = Vec::new();
    fields(&bounded(data, named, tags)?, prefix, &mut cuts);
    if cuts.is_empty() {
        return Ok(None);
    }
    // Fields are read in name order, the document has its own.
    cuts.sort_unstable_by_key(|cut| cut.start);
    let mut out = Vec::with_capacity(data.len());
    let mut kept = 0;
    for cut in cuts {
        out.extend(&data[kept..cut.start]);
        kept = cut.end;
    }
    out.extend(&data[kept..]);
    Ok(Some(out))
}

pub(super) fn root(data: &[u8]) -> Result<Compound<'_>> {
    document(data, true)
}

pub(super) fn document(data: &[u8], named: bool) -> Result<Compound<'_>> {
    bounded(data, named, MAX_TAGS)
}

/// A chunk of a region file. Entity records may have a root without a name.
pub(super) fn chunk(data: &[u8], named: bool) -> Result<Compound<'_>> {
    bounded(data, named, MAX_CHUNK_TAGS)
}

pub(super) fn bounded(data: &[u8], named: bool, tags: usize) -> Result<Compound<'_>> {
    if data.len() > MAX_NBT_BYTES {
        return Err(invalid("nbt", "document exceeds byte limit"));
    }
    let mut input = Reader {
        rest: data,
        offset: 0,
        remaining_tags: tags,
    };
    if input.byte()? != 10 {
        return Err(input.error("expected a root compound"));
    }
    if named {
        input.string()?;
    }
    let root = input.compound(1)?;
    if !input.rest.is_empty() {
        return Err(input.error("trailing bytes after document"));
    }
    Ok(root)
}

struct Reader<'a> {
    rest: &'a [u8],
    offset: usize,
    remaining_tags: usize,
}

impl<'a> Reader<'a> {
    fn error(&self, reason: &'static str) -> ChunkError {
        ChunkError::Malformed {
            offset: self.offset,
            reason,
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self
            .rest
            .split_at_checked(n)
            .ok_or_else(|| self.error("truncated value"))?;
        self.rest = rest;
        self.offset += n;
        Ok(bytes)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| self.error("truncated number"))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.fixed::<1>()?[0])
    }

    fn string(&mut self) -> Result<&'a [u8]> {
        let len = u16::from_be_bytes(self.fixed()?);
        self.take(usize::from(len))
    }

    fn count(&mut self) -> Result<usize> {
        usize::try_from(i32::from_be_bytes(self.fixed()?))
            .map_err(|_| self.error("negative collection length"))
    }

    fn array(&mut self, width: usize) -> Result<&'a [u8]> {
        let len = self
            .count()?
            .checked_mul(width)
            .ok_or_else(|| self.error("array length overflow"))?;
        self.take(len)
    }

    fn compound(&mut self, depth: usize) -> Result<Compound<'a>> {
        let start = self.offset;
        let mut fields = BTreeMap::new();
        loop {
            let id = self.byte()?;
            if id == 0 {
                break;
            }
            let name = self.string()?;
            let offset = self.offset;
            let value = self.payload(id, depth + 1)?;
            let field = Field {
                value,
                span: offset..self.offset,
            };
            if fields.insert(name, field).is_some() {
                return Err(self.error("duplicate compound key"));
            }
        }
        Ok(Compound {
            fields,
            span: start..self.offset,
        })
    }

    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag<'a>> {
        if depth > MAX_DEPTH {
            return Err(self.error("nesting limit exceeded"));
        }
        if self.remaining_tags == 0 {
            return Err(self.error("tag count limit exceeded"));
        }
        self.remaining_tags -= 1;
        Ok(match id {
            1 => Tag::Integral(i64::from(self.byte()? as i8)),
            2 => Tag::Short(i16::from_be_bytes(self.fixed()?)),
            3 => Tag::Int(i32::from_be_bytes(self.fixed()?)),
            4 => Tag::Integral(i64::from_be_bytes(self.fixed()?)),
            5 => Tag::Float(f32::from_be_bytes(self.fixed()?)),
            6 => Tag::Double(f64::from_be_bytes(self.fixed()?)),
            7 => Tag::Bytes(self.array(1)?),
            8 => Tag::Text(self.string()?),
            9 => {
                let item = self.byte()?;
                let count = self.count()?;
                if item > 12 || (item == 0 && count != 0) {
                    return Err(self.error("invalid list tag type"));
                }
                if count > self.remaining_tags || count > self.rest.len() {
                    return Err(self.error("list exceeds tag or byte limit"));
                }
                // Never reserve from an unverified length, including in nested lists.
                let mut entries = Vec::new();
                for _ in 0..count {
                    entries.push(self.payload(item, depth + 1)?);
                }
                Tag::List(item, entries)
            }
            10 => Tag::Compound(self.compound(depth)?),
            11 => Tag::Ints(self.array(4)?),
            12 => Tag::Longs(self.array(8)?),
            _ => return Err(self.error("unknown tag type")),
        })
    }
}
