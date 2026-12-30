//! Transport for a folder. No extraction, links, compression or file metadata.
//! The header is followed by records until EOF. Each record contains the name
//! length and data length as little-endian u32s, the UTF-8 path and raw bytes.
use std::collections::{BTreeMap, BTreeSet};

use crate::Problem;

const HEADER: &[u8] = b"ATOLL-PART-1\n";
pub(crate) const MAX_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_ENTRIES: usize = 1024;

/// Maximum wire size, including a 240-byte path and two lengths per file.
pub const BUNDLE_LIMIT: u64 = MAX_BYTES + MAX_ENTRIES as u64 * 248 + HEADER.len() as u64;

fn error(message: &str) -> Problem {
    Problem::new(".", 1, message)
}

pub(crate) fn validate(files: &BTreeMap<String, Vec<u8>>) -> Result<(), Problem> {
    let mut names = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut bytes = 0;
    for (name, data) in files {
        if !crate::path(name) || name.split('/').any(|s| s.eq_ignore_ascii_case(".git")) {
            return Err(error("Use portable relative names without Git metadata"));
        }
        let mut path = String::new();
        for segment in name.split('/') {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(segment);
            if path != *name && !directories.insert(path.clone()) {
                continue;
            }
            if !names.insert(path.to_ascii_lowercase()) {
                return Err(error(
                    "Give each file and directory a distinct name, even ignoring case",
                ));
            }
            if names.len() > MAX_ENTRIES {
                return Err(error("Use at most 1024 files and directories"));
            }
        }
        bytes += data.len() as u64;
        if bytes > MAX_BYTES {
            return Err(error("Keep the folder within 32 MiB"));
        }
        match name.as_str() {
            "part.toml" if data.len() > crate::manifest::MAX_MANIFEST => {
                return Err(error("Keep part.toml within 64 KiB"));
            }
            "part.lock" if data.len() > 1024 * 1024 => {
                return Err(error("Keep part.lock within 1 MiB"));
            }
            _ => {}
        }
    }
    if !files.contains_key("part.toml") {
        return Err(error("Add part.toml at the top of the folder"));
    }
    Ok(())
}

/// Package a folder for a single bounded upload from a browser or terminal.
pub fn encode_folder(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, Problem> {
    validate(files)?;
    let mut out = HEADER.to_vec();
    for (name, bytes) in files {
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

/// Read an uploaded folder without writing any caller-controlled paths.
pub fn decode_folder(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, Problem> {
    let bad = || error("Upload the complete part folder again");
    if data.len() as u64 > BUNDLE_LIMIT {
        return Err(error("Keep the folder within 32 MiB and 1024 entries"));
    }
    let mut data = data.strip_prefix(HEADER).ok_or_else(bad)?;
    let mut files = BTreeMap::new();
    while !data.is_empty() {
        if files.len() == MAX_ENTRIES {
            return Err(error("Use at most 1024 files and directories"));
        }
        let (header, rest) = data.split_first_chunk::<8>().ok_or_else(bad)?;
        let (a, b) = header.split_at(4);
        let len = |bytes: &[u8]| {
            Ok::<_, Problem>(u32::from_le_bytes(bytes.try_into().map_err(|_| bad())?) as usize)
        };
        let name_len = len(a)?;
        if name_len > 240 {
            return Err(error("Keep each file name within 240 bytes"));
        }
        let (name, rest) = rest.split_at_checked(name_len).ok_or_else(bad)?;
        let name = std::str::from_utf8(name).map_err(|_| bad())?;
        let (bytes, rest) = rest.split_at_checked(len(b)?).ok_or_else(bad)?;
        if files.insert(name.to_owned(), bytes.to_vec()).is_some() {
            return Err(error("Give each file a unique name"));
        }
        data = rest;
    }
    validate(&files)?;
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_round_trips_raw_bytes_and_rejects_ambiguous_names() {
        let mut files =
            BTreeMap::from([("part.toml".into(), vec![1]), ("a/b".into(), vec![0, 255])]);
        let mut bytes = encode_folder(&files).unwrap();
        assert_eq!(decode_folder(&bytes).unwrap(), files);
        bytes.pop();
        assert!(decode_folder(&bytes).is_err());
        for path in [
            "a",
            "A/c",
            "A/B",
            "/abs",
            "../escape",
            "./file",
            ".git/config",
            "a//b",
        ] {
            files.insert(path.into(), vec![]);
            assert!(encode_folder(&files).is_err(), "{path}");
            files.remove(path);
        }
    }
}
