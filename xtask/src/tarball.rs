//! Deterministic gzip-compressed POSIX ustar archives.
//!
//! Entries are written in the given order with a fixed timestamp, numeric
//! owner 0 and normalized modes, so the same staged tree always produces the
//! same bytes.

use std::io::Write;

use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, GzBuilder};

const BLOCK: usize = 512;

/// One archive member. Directories carry no data.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Entry<'a> {
    pub(crate) path: String,
    pub(crate) data: Option<&'a [u8]>,
    pub(crate) executable: bool,
}

/// Write `entries` as a `.tar.gz` stream with every timestamp set to `mtime`.
pub(crate) fn write(out: impl Write, entries: &[Entry<'_>], mtime: u64) -> Result<()> {
    // A zero gzip timestamp and no file name keep the header reproducible.
    let mut gz = GzBuilder::new().mtime(0).write(out, Compression::default());
    for entry in entries {
        let header = header(entry, mtime)?;
        gz.write_all(&header)?;
        if let Some(data) = entry.data {
            gz.write_all(data)?;
            let padding = (BLOCK - data.len() % BLOCK) % BLOCK;
            gz.write_all(&vec![0; padding])?;
        }
    }
    gz.write_all(&[0; 2 * BLOCK])?;
    gz.finish()?.flush()?;
    Ok(())
}

fn header(entry: &Entry<'_>, mtime: u64) -> Result<[u8; BLOCK]> {
    let mut block = [0u8; BLOCK];
    let directory = entry.data.is_none();
    let path = if directory {
        format!("{}/", entry.path.trim_end_matches('/'))
    } else {
        entry.path.clone()
    };
    ensure!(
        !path.is_empty()
            && path.is_ascii()
            && !path.starts_with('/')
            && path.split('/').all(|part| part != ".." && part != "."),
        "unsafe archive path {path:?}"
    );
    let (prefix, name) = split(&path)?;
    block[..name.len()].copy_from_slice(name.as_bytes());
    let mode = if directory || entry.executable {
        0o755
    } else {
        0o644
    };
    octal(&mut block[100..108], mode)?;
    octal(&mut block[108..116], 0)?;
    octal(&mut block[116..124], 0)?;
    let size = entry.data.map_or(0, <[u8]>::len) as u64;
    octal(&mut block[124..136], size)?;
    octal(&mut block[136..148], mtime)?;
    block[156] = if directory { b'5' } else { b'0' };
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    block[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    // The checksum is computed with its own field set to spaces.
    block[148..156].fill(b' ');
    let sum: u32 = block.iter().map(|&b| u32::from(b)).sum();
    let digits = format!("{sum:06o}\0 ");
    block[148..156].copy_from_slice(digits.as_bytes());
    Ok(block)
}

/// Split a path into the ustar prefix (up to 155 bytes) and name (up to 100).
fn split(path: &str) -> Result<(&str, &str)> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    // Directories end with a slash, which must stay in the name field.
    let search = path.strip_suffix('/').unwrap_or(path);
    for (index, _) in search.match_indices('/') {
        let (prefix, name) = (&path[..index], &path[index + 1..]);
        if prefix.len() <= 155 && name.len() <= 100 && !name.is_empty() {
            return Ok((prefix, name));
        }
    }
    bail!("archive path is too long for ustar: {path}")
}

fn octal(field: &mut [u8], value: u64) -> Result<()> {
    let width = field.len() - 1;
    let digits = format!("{value:0width$o}");
    ensure!(
        digits.len() == width,
        "value {value} does not fit the field"
    );
    field[..width].copy_from_slice(digits.as_bytes());
    field[width] = 0;
    Ok(())
}

/// Read back our ustar format, borrowing payloads from the decompressed archive.
pub(crate) fn list(tar: &[u8]) -> Result<Vec<Entry<'_>>> {
    let mut members = Vec::new();
    let mut offset = 0;
    while offset + BLOCK <= tar.len() {
        let block = &tar[offset..offset + BLOCK];
        if block.iter().all(|&b| b == 0) {
            break;
        }
        let field = move |range: std::ops::Range<usize>| -> Result<&str> {
            let raw = &block[range];
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            std::str::from_utf8(&raw[..end]).context("non-UTF-8 tar header")
        };
        let number = move |range: std::ops::Range<usize>| -> Result<u64> {
            let text = field(range)?.trim();
            u64::from_str_radix(text, 8).context("invalid octal field")
        };
        let mut check = block.to_vec();
        check[148..156].fill(b' ');
        let sum: u64 = check.iter().map(|&b| u64::from(b)).sum();
        ensure!(sum == number(148..156)?, "tar header checksum mismatch");
        let prefix = field(345..500)?;
        let name = field(0..100)?;
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let size = usize::try_from(number(124..136)?)?;
        let mode = number(100..108)?;
        offset += BLOCK;
        let payload = tar[offset..].get(..size).context("truncated tar member")?;
        let member = match block[156] {
            b'5' if size == 0 && mode == 0o755 => Entry {
                path: path
                    .strip_suffix('/')
                    .context("invalid directory name")?
                    .to_owned(),
                executable: false,
                data: None,
            },
            b'0' if matches!(mode, 0o644 | 0o755) => Entry {
                path,
                executable: mode == 0o755,
                data: Some(payload),
            },
            _ => bail!("invalid tar member type or mode for {path}"),
        };
        members.push(member);
        offset += size.next_multiple_of(BLOCK);
    }
    ensure!(
        tar.get(offset..) == Some(&[0; 2 * BLOCK][..]),
        "invalid tar ending"
    );
    Ok(members)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn file<'a>(path: &str, data: &'a [u8], executable: bool) -> Entry<'a> {
        Entry {
            path: path.to_owned(),
            data: Some(data),
            executable,
        }
    }

    #[test]
    fn archives_are_reproducible_and_round_trip() -> Result<()> {
        let long = format!("top/{}/LICENSE-APACHE", "a".repeat(120));
        let body = [b'x'; 700];
        let entries = [
            Entry {
                path: "top".into(),
                data: None,
                executable: false,
            },
            file("top/atoll", b"\x7fELF", true),
            file(&long, &body, false),
        ];
        let mut first = Vec::new();
        write(&mut first, &entries, 1_700_000_000)?;
        let mut second = Vec::new();
        write(&mut second, &entries, 1_700_000_000)?;
        assert_eq!(first, second);

        let mut tar = Vec::new();
        flate2::read::GzDecoder::new(first.as_slice()).read_to_end(&mut tar)?;
        assert_eq!(tar.len() % BLOCK, 0);
        assert_eq!(list(&tar)?, entries);
        tar.truncate(tar.len() - BLOCK);
        assert!(list(&tar).is_err());
        Ok(())
    }

    #[test]
    fn unsafe_or_oversized_paths_are_rejected() {
        for path in ["/etc/passwd", "top/../escape", "", "top/./x"] {
            assert!(header(&file(path, b"", false), 0).is_err(), "{path}");
        }
        let flat = "x".repeat(101);
        assert!(header(&file(&flat, b"", false), 0).is_err());
    }
}
