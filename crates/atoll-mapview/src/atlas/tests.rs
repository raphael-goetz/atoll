use super::*;

fn header(count: u16) -> Vec<u8> {
    let mut bytes = b"ATMA\x01\0".to_vec();
    bytes.extend(count.to_le_bytes());
    bytes
}

fn add(bytes: &mut Vec<u8>, id: &str, size: [u16; 2], pixels: &[u8]) {
    bytes.extend(id.as_bytes());
    for side in size {
        bytes.extend(side.to_le_bytes());
    }
    bytes.extend(pixels);
}

fn decode(data: &[u8]) -> Result<Atlas, AtlasError> {
    Atlas::decode(blake3::hash(data).to_hex().as_str(), data)
}

pub(crate) fn fixture(size: [u16; 2], pixels: &[u8]) -> Result<(Atlas, String), AtlasError> {
    let mut bytes = header(1);
    let id = blake3::hash(pixels).to_string();
    add(&mut bytes, &id, size, pixels);
    Ok((decode(&bytes)?, id))
}

#[test]
fn rejects_stale_digests_duplicate_sprites_and_inconsistent_framing() {
    let id = blake3::hash(b"sprite").to_string();
    let mut bytes = header(1);
    add(&mut bytes, &id, [1, 1], &[255; 4]);
    assert!(matches!(
        Atlas::decode(&id, &bytes),
        Err(AtlasError::Digest)
    ));
    let uppercase = blake3::hash(&bytes).to_string().to_uppercase();
    assert!(matches!(
        Atlas::decode(&uppercase, &bytes),
        Err(AtlasError::Digest)
    ));
    for i in [0, 3, 5, 7, 9, 64, bytes.len() - 1] {
        assert!(matches!(decode(&bytes[..i]), Err(Format)));
    }
    let mut invalid_id = bytes.clone();
    invalid_id[8] = b'A';
    assert!(matches!(decode(&invalid_id), Err(Format)));
    let mut duplicate = bytes.clone();
    duplicate[6] = 2;
    add(&mut duplicate, &id, [1, 1], &[0; 4]);
    assert!(matches!(decode(&duplicate), Err(Format)));
    bytes.push(0);
    assert!(matches!(decode(&bytes), Err(Format)));
    assert!(matches!(decode(&header(4097)), Err(Format)));
    assert!(matches!(fixture([129, 1], &[0; 129 * 4]), Err(Format)));
    assert!(matches!(fixture([0, 1], &[]), Err(Format)));
    assert!(matches!(
        Atlas::decode("", &vec![0; MAX_BYTES + 1]),
        Err(Format)
    ));
}

#[test]
fn colors_are_premultiplied_before_filtering_and_alpha_is_picked_at_full_size()
-> Result<(), AtlasError> {
    let (a, id) = fixture(
        [2, 2],
        &[
            100, 20, 2, 255, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0,
        ],
    )?;
    assert_eq!(a.size, [3, 2]);
    assert_eq!(a.rect(&id), Some([0, 0, 2, 2]));
    assert_eq!(&a.pixels[4..8], [0; 4]);
    assert_eq!(&a.pixels[8..12], [25, 5, 1, 64]);
    assert_eq!(a.alpha(&id, [0.2, 0.2]), Some(255));
    assert_eq!(a.alpha(&id, [-0.8, 1.2]), Some(255));
    assert_eq!(a.alpha(&id, [0.2, 0.9]), Some(0));
    assert_eq!(a.alpha("wrong id", [0.2, 0.2]), None);
    Ok(())
}

#[test]
fn every_level_stays_inside_its_sprite_even_for_transposed_and_odd_sizes() -> Result<(), AtlasError>
{
    let sides: [u16; 12] = [1, 2, 3, 7, 8, 15, 16, 29, 32, 63, 64, 128];
    let mut data = header((sides.len() * sides.len()) as u16);
    for w in sides {
        for h in sides {
            let color = [w as u8, h as u8, 100, 255];
            let id = blake3::hash(&color).to_string();
            add(&mut data, &id, [w, h], &color.repeat(usize::from(w * h)));
        }
    }
    let atlas = decode(&data)?;
    for slot in atlas.slots.values() {
        let [x, y, w, h] = slot.rect.map(usize::from);
        let expected = [w as u8, h as u8, 100, 255];
        let (w, h) = (w.min(h), w.max(h));
        for level in 0..=h.ilog2() {
            let (left, top) = if level == 0 {
                (x, y)
            } else {
                (x + w, y + h - (h >> (level - 1)))
            };
            for row in top..top + (h >> level) {
                for col in left..left + (w >> level).max(1) {
                    let i = (row * atlas.size[0] + col) * 4;
                    assert_eq!(&atlas.pixels[i..i + 4], expected);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn limits_total_texels_and_accounts_for_the_cpu_and_gpu_copies() -> Result<(), AtlasError> {
    let mut data = header(64);
    let pixels = vec![255; 128 * 128 * 4];
    for index in 0..64 {
        let id = blake3::hash(&[index]).to_string();
        add(&mut data, &id, [128, 128], &pixels);
    }
    let mut atlas = decode(&data)?;
    assert!(atlas.size.into_iter().all(|n| n <= 2048));
    let before = atlas.bytes();
    let staging = atlas.pixels.capacity();
    atlas.pixels = Vec::new();
    assert_eq!(before - atlas.bytes(), staging);
    assert!(atlas.bytes() >= MAX_TEXELS + staging);
    data[6] = 65;
    add(&mut data, &blake3::hash(&[64]).to_string(), [1, 1], &[0; 4]);
    assert!(matches!(decode(&data), Err(Format)));
    Ok(())
}
