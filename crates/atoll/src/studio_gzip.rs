//! Shared by the packager and the host's three themed index variants.

use std::io::{self, Write};

pub(super) fn smaller(data: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let mut encoder = flate2::GzBuilder::new()
        .mtime(0)
        .operating_system(255)
        .write(Vec::new(), flate2::Compression::best());
    encoder.write_all(data)?;
    let encoded = encoder.finish()?;
    Ok((encoded.len() < data.len()).then_some(encoded))
}
