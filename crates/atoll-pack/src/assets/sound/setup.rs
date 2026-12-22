//! The mode table at the end of a Vorbis setup header (Vorbis I, section 4.2.4).
//!
//! The table has no offset and cannot be found safely from the end, so every
//! configuration before it is walked. Nothing is decoded or stored.

/// Least significant bit first, as in Vorbis I, section 2.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// Up to 32 bits.
    fn take(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for bit in 0..count {
            let byte = self.data.get(self.at / 8)?;
            value |= u32::from((byte >> (self.at % 8)) & 1) << bit;
            self.at += 1;
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        self.take(1).map(|bit| bit == 1)
    }

    fn skip(&mut self, count: u64) -> Option<()> {
        let at = self.at.checked_add(usize::try_from(count).ok()?)?;
        (at <= self.data.len() * 8).then(|| self.at = at)
    }

    /// Read a value that must be zero.
    fn zero(&mut self, count: u32) -> Option<()> {
        (self.take(count)? == 0).then_some(())
    }
}

/// Bits needed for this value, `ilog` in the specification.
fn width(value: u32) -> u32 {
    u32::BITS - value.leading_zeros()
}

/// Whether each mode uses the long block, or `None` for a malformed header.
pub(super) fn modes(packet: &[u8], channels: u8) -> Option<Vec<bool>> {
    let mut bits = Bits {
        data: packet.strip_prefix(b"\x05vorbis")?,
        at: 0,
    };
    for _ in 0..=bits.take(8)? {
        codebook(&mut bits)?;
    }
    // Placeholders for time domain transforms.
    for _ in 0..=bits.take(6)? {
        bits.zero(16)?;
    }
    for _ in 0..=bits.take(6)? {
        floor(&mut bits)?;
    }
    for _ in 0..=bits.take(6)? {
        residue(&mut bits)?;
    }
    for _ in 0..=bits.take(6)? {
        mapping(&mut bits, channels)?;
    }
    let mut modes = Vec::new();
    for _ in 0..=bits.take(6)? {
        modes.push(bits.flag()?);
        // Window and transform type have one value each. Then the mapping.
        bits.zero(32)?;
        bits.skip(8)?;
    }
    bits.flag()?.then_some(modes)
}

fn codebook(bits: &mut Bits<'_>) -> Option<()> {
    if bits.take(24)? != 0x56_4342 {
        return None;
    }
    let dimensions = bits.take(16)?;
    let entries = bits.take(24)?;
    if dimensions == 0 {
        return None;
    }
    if bits.flag()? {
        // Ordered: how many entries have each length. Every read takes at
        // least one bit.
        bits.skip(5)?;
        let mut left = entries;
        while left > 0 {
            left = left.checked_sub(bits.take(width(left))?)?;
        }
    } else {
        let sparse = bits.flag()?;
        for _ in 0..entries {
            if !sparse || bits.flag()? {
                bits.skip(5)?;
            }
        }
    }
    let values = match bits.take(4)? {
        0 => return Some(()),
        1 => u64::from(lattice(entries, dimensions)),
        2 => u64::from(entries) * u64::from(dimensions),
        _ => return None,
    };
    // Minimum and delta.
    bits.skip(64)?;
    let size = u64::from(bits.take(4)?) + 1;
    bits.skip(1 + values * size)
}

/// The largest number whose power of `dimensions` does not exceed `entries`.
fn lattice(entries: u32, dimensions: u32) -> u32 {
    if dimensions == 1 {
        return entries;
    }
    // At most 4096 steps, because entries have 24 bits.
    let mut number = 0_u32;
    while (number + 1)
        .checked_pow(dimensions)
        .is_some_and(|power| power <= entries)
    {
        number += 1;
    }
    number
}

fn floor(bits: &mut Bits<'_>) -> Option<()> {
    match bits.take(16)? {
        0 => {
            // Order, rate, bark map size, amplitude bits and offset.
            bits.skip(8 + 16 + 16 + 6 + 8)?;
            let books = u64::from(bits.take(4)?) + 1;
            bits.skip(8 * books)
        }
        1 => {
            let mut partitions = Vec::new();
            for _ in 0..bits.take(5)? {
                partitions.push(bits.take(4)? as usize);
            }
            let mut dimensions = Vec::new();
            for _ in 0..partitions.iter().max().map_or(0, |last| last + 1) {
                dimensions.push(u64::from(bits.take(3)?) + 1);
                let subclasses = bits.take(2)?;
                if subclasses > 0 {
                    bits.skip(8)?;
                }
                bits.skip(8 << subclasses)?;
            }
            // Multiplier.
            bits.skip(2)?;
            let range = u64::from(bits.take(4)?);
            let points: u64 = partitions
                .iter()
                .filter_map(|class| dimensions.get(*class))
                .sum();
            bits.skip(points * range)
        }
        _ => None,
    }
}

fn residue(bits: &mut Bits<'_>) -> Option<()> {
    if bits.take(16)? > 2 {
        return None;
    }
    // Begin, end and partition size.
    bits.skip(24 * 3)?;
    let classifications = bits.take(6)? + 1;
    bits.skip(8)?;
    let mut books = 0;
    for _ in 0..classifications {
        books += bits.take(3)?.count_ones();
        if bits.flag()? {
            books += bits.take(5)?.count_ones();
        }
    }
    bits.skip(8 * u64::from(books))
}

fn mapping(bits: &mut Bits<'_>, channels: u8) -> Option<()> {
    bits.zero(16)?;
    let submaps = if bits.flag()? {
        u64::from(bits.take(4)?) + 1
    } else {
        1
    };
    if bits.flag()? {
        let steps = u64::from(bits.take(8)?) + 1;
        let channel = width(u32::from(channels).saturating_sub(1));
        bits.skip(steps * 2 * u64::from(channel))?;
    }
    bits.zero(2)?;
    if submaps > 1 {
        bits.skip(4 * u64::from(channels))?;
    }
    // Time placeholder, floor and residue.
    bits.skip(24 * submaps)
}
