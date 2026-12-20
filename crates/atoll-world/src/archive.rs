//! Validate names, headers and declared budgets before writing a private upload.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use zip::ZipArchive;

use crate::{Result, invalid};

pub(crate) const MAX_FILES: usize = 32_768;
pub(crate) const MAX_BYTES: u64 = 1 << 30;

pub(crate) fn safe_path(path: &str) -> bool {
    path.len() <= 1024
        && path.split('/').count() <= 32
        && path.split('/').all(|part| {
            if part.is_empty()
                || part.len() > 255
                || part.ends_with(['.', ' '])
                || part.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
                || part.chars().any(char::is_control)
            {
                return false;
            }
            // Windows reserves device names even when followed by an extension.
            let stem = part
                .split_once('.')
                .map_or(part, |(stem, _)| stem)
                .trim_end()
                .to_ascii_uppercase();
            !matches!(
                stem.as_str(),
                "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
            ) && !["COM", "LPT"].into_iter().any(|prefix| {
                stem.strip_prefix(prefix)
                    .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
            })
        })
}

// ZipArchive allocates its index from the footer. Bound that allocation before
// asking it to open the upload. A single-disk ZIP32 is enough for our limits.
fn check_footer(reader: &mut (impl Read + Seek)) -> Result<()> {
    let len = reader.seek(SeekFrom::End(0))?;
    if !(22..=MAX_BYTES).contains(&len) {
        return Err(invalid("upload", "invalid ZIP size"));
    }
    // 22-byte end record, optional comment and room for a ZIP64 locator.
    let start = len.saturating_sub(22 + 65_536 + 20);
    reader.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (len - start) as usize];
    reader.read_exact(&mut tail)?;
    let offset = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(|| invalid("upload", "missing ZIP footer"))?;
    let end = &tail[offset..];
    if end.len() < 22 || (offset >= 20 && &tail[offset - 20..offset - 16] == b"PK\x06\x07") {
        return Err(invalid("upload", "expected a ZIP32 footer"));
    }
    let short = |i: usize| usize::from(u16::from_le_bytes([end[i], end[i + 1]]));
    let long = |i: usize| {
        u64::from(u32::from_le_bytes([
            end[i],
            end[i + 1],
            end[i + 2],
            end[i + 3],
        ]))
    };
    if short(4) != 0
        || short(6) != 0
        || short(8) != short(10)
        || short(10) > MAX_FILES
        || long(12) > 8 * 1024 * 1024
        || long(12) + long(16) != start + offset as u64
        || 22 + short(20) != end.len()
    {
        return Err(invalid("upload", "invalid or oversized ZIP directory"));
    }
    Ok(())
}

/// The caller owns a fresh private directory and removes it on every exit.
pub(crate) fn extract(mut reader: impl Read + Seek, target: &Path) -> Result<PathBuf> {
    check_footer(&mut reader)?;
    let mut archive = ZipArchive::new(reader)?;
    if archive.len() > MAX_FILES {
        return Err(invalid("upload", "too many ZIP entries"));
    }
    // Reject duplicate raw names, overlaps, hidden local headers and mismatches.
    archive.validate_header_consistency()?;
    let mut remaining = MAX_BYTES;
    let mut names = HashSet::new();
    let mut entries = Vec::new();
    let mut root = None;
    for i in 0..archive.len() {
        let entry = archive.by_index_data(i)?;
        let name = std::str::from_utf8(entry.name_raw())
            .map_err(|_| invalid(format!("upload/{i}"), "expected a UTF-8 ZIP path"))?;
        let path = name.strip_suffix('/').unwrap_or(name);
        if !safe_path(path) || !names.insert(path.to_lowercase()) {
            return Err(invalid(
                format!("upload/{i}"),
                "unsafe or duplicate ZIP path",
            ));
        }
        let directory = entry.is_dir();
        let kind = entry.unix_mode().unwrap_or_default() & 0o170000;
        if entry.is_symlink()
            || entry.encrypted()
            || (kind != 0 && kind != if directory { 0o040000 } else { 0o100000 })
            || (directory && entry.size() != 0)
        {
            return Err(invalid(path, "expected a regular file or directory"));
        }
        remaining = remaining
            .checked_sub(entry.size())
            .ok_or_else(|| invalid(path, "ZIP expansion exceeds world size limit"))?;
        let relative = Path::new(path);
        if !directory && relative.file_name().is_some_and(|n| n == "level.dat") {
            if root.is_some() || relative.components().count() > 2 {
                return Err(invalid(
                    path,
                    "expected a single world at root or one folder deep",
                ));
            }
            root = relative.parent().map(Path::to_owned);
        }
        entries.push((path.to_owned(), directory));
    }
    let root = root.ok_or_else(|| invalid("level.dat", "missing world metadata"))?;
    if let Some((path, _)) = entries
        .iter()
        .find(|(path, _)| !Path::new(path).starts_with(&root))
    {
        return Err(invalid(path, "entry outside world folder"));
    }
    for (i, (path, directory)) in entries.iter().enumerate() {
        let output = target.join(path);
        if *directory {
            fs::create_dir_all(output)?;
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create_new(output)?;
        let entry = archive.by_index(i)?;
        let expected = entry.size();
        // Drain through EOF for CRC verification, never trusting declared size.
        let actual = io::copy(&mut entry.take(expected + 1), &mut file)
            .map_err(|_| invalid(path, "ZIP extraction failed"))?;
        if actual != expected {
            return Err(invalid(path, "ZIP length mismatch"));
        }
    }
    Ok(target.join(root))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;
    use crate::WorldError;

    fn fixture(names: &[&str]) -> Cursor<Vec<u8>> {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for name in names {
            archive
                .start_file(*name, SimpleFileOptions::DEFAULT)
                .unwrap();
            archive.write_all(b"payload").unwrap();
        }
        archive.finish().unwrap()
    }

    #[test]
    fn extracts_either_layout_and_rejects_multiple_roots() {
        for prefix in ["", "map/"] {
            let dir = tempfile::tempdir().unwrap();
            let input = fixture(&[
                &format!("{prefix}level.dat"),
                &format!("{prefix}region/r.-1.0.mca"),
            ]);
            let root = extract(input, dir.path()).unwrap();
            assert_eq!(
                fs::read(root.join("region/r.-1.0.mca")).unwrap(),
                b"payload"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(extract(fixture(&["a/level.dat", "b/level.dat"]), dir.path()).is_err());
    }

    #[test]
    fn rejects_traversal_aliases_links_and_special_names() {
        for name in [
            "",
            "/tmp/file",
            "d/../x",
            "..",
            "a//b",
            "./level.dat",
            "a\\b",
            "C:x",
            "a\0b",
            "d/CON.dat",
            "LPT1",
            "x.",
        ] {
            assert!(!safe_path(name));
        }
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "../escape",
            "a/../x",
            "Level.dat",
            "region\\r.0.0.mca",
            "NUL",
        ] {
            let error = extract(fixture(&["level.dat", name]), dir.path()).unwrap_err();
            assert!(matches!(
                error,
                WorldError::Invalid { .. } | WorldError::Zip(_)
            ));
        }
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .add_symlink("level.dat", "outside", SimpleFileOptions::DEFAULT)
            .unwrap();
        assert!(extract(archive.finish().unwrap(), dir.path()).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn refuses_duplicate_names_and_overlapping_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = fixture(&["level.dat", "other.dat"]).into_inner();
        for offset in 0..=input.len() - 9 {
            if &input[offset..offset + 9] == b"other.dat" {
                input[offset..offset + 9].copy_from_slice(b"level.dat");
            }
        }
        assert!(extract(Cursor::new(input), dir.path()).is_err());
        let mut input = fixture(&["level.dat", "other.dat"]).into_inner();
        let central = input.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let length = u32::from_le_bytes(input[18..22].try_into().unwrap()) + 4;
        input[18..22].copy_from_slice(&length.to_le_bytes());
        input[central + 20..central + 24].copy_from_slice(&length.to_le_bytes());
        assert!(extract(Cursor::new(input), dir.path()).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_unbounded_directory_and_declared_expansion_before_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = fixture(&["level.dat"]).into_inner();
        let footer = input.len() - 22;
        input[footer + 8..footer + 12].fill(0xff);
        assert!(matches!(
            extract(Cursor::new(input), dir.path()),
            Err(WorldError::Invalid { .. })
        ));
        let mut input = fixture(&["level.dat"]).into_inner();
        let central = input.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let size = (MAX_BYTES as u32 + 1).to_le_bytes();
        input[22..26].copy_from_slice(&size);
        input[central + 24..central + 28].copy_from_slice(&size);
        assert!(matches!(
            extract(Cursor::new(input), dir.path()),
            Err(WorldError::Invalid { .. })
        ));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
