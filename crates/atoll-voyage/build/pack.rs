//! Byte streams for atoll_tide::Sprite. No dictionary survives across frames.

/// Each tag introduces literals, one repeated ink, or a short backward copy.
pub(crate) fn pack(pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut recent = vec![usize::MAX; 4096];
    let mut literal = 0;
    let mut i = 0;
    while i + 2 < pixels.len() {
        let rest = &pixels[i..];
        let key = ((usize::from(rest[0]) * 251 + usize::from(rest[1])) * 251
            + usize::from(rest[2]))
            & 4095;
        let prev = std::mem::replace(&mut recent[key], i);
        let limit = rest.len().min(66);
        let mut run = 1;
        while run < limit && rest[run] == rest[0] {
            run += 1;
        }
        let mut copied = 0;
        if prev < i && i - prev <= u16::MAX as usize {
            while copied < limit && pixels[prev + copied] == rest[copied] {
                copied += 1;
            }
        }
        if run < 3 && copied < 4 {
            i += 1;
            continue;
        }
        literals(&mut out, &pixels[literal..i]);
        if run >= 3 && run + 1 >= copied {
            out.extend([128 + (run - 3) as u8, rest[0]]);
            i += run;
        } else {
            out.push(192 + (copied - 3) as u8);
            out.extend(((i - prev) as u16).to_le_bytes());
            i += copied;
        }
        literal = i;
    }
    literals(&mut out, &pixels[literal..]);
    out
}
fn literals(out: &mut Vec<u8>, bytes: &[u8]) {
    for chunk in bytes.chunks(128) {
        out.push((chunk.len() - 1) as u8);
        out.extend_from_slice(chunk);
    }
}
