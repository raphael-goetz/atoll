//! The figure from the front, drawn from the pixels of the skin file here in
//! the browser. Nothing is asked from another service.

use dioxus::prelude::*;
use serde_json::Value;

use crate::{
    content::{
        Shared,
        model::{Image, decode_png},
        raster::Frame,
    },
    kraken::{Cms, picture::Pixels},
};

const SKIN: usize = 64;
const SCALE: usize = 8;
const WIDTH: usize = 16;
const HEIGHT: usize = 32;

/// One part seen from the front.
struct Part {
    /// Where it is on the figure.
    to: [usize; 2],
    size: [usize; 2],
    /// Where the skin and the layer over it are in the file.
    from: [[usize; 2]; 2],
}

/// A player stands facing us, so the right arm is on our left.
fn parts(slim: bool) -> [Part; 6] {
    let arm = if slim { 3 } else { 4 };
    let part = |to, size, from| Part { to, size, from };
    [
        part([4, 20], [4, 12], [[4, 20], [4, 36]]),
        part([8, 20], [4, 12], [[20, 52], [4, 52]]),
        part([4, 8], [8, 12], [[20, 20], [20, 36]]),
        part([4 - arm, 8], [arm, 12], [[44, 20], [44, 36]]),
        part([12, 8], [arm, 12], [[36, 52], [52, 52]]),
        part([4, 0], [8, 8], [[8, 8], [40, 8]]),
    ]
}

fn front(skin: &Image, slim: bool) -> Frame {
    let mut rgba = vec![0_u8; WIDTH * HEIGHT * SCALE * SCALE * 4];
    for part in parts(slim) {
        for (layer, [u, v]) in part.from.into_iter().enumerate() {
            for (x, y) in (0..part.size[1]).flat_map(|y| (0..part.size[0]).map(move |x| (x, y))) {
                let at = ((v + y) * SKIN + u + x) * 4;
                let Some(&[r, g, b, alpha]) = skin.rgba.get(at..at + 4) else {
                    continue;
                };
                // The game draws the skin itself without holes.
                let alpha = if layer == 0 { 255 } else { alpha };
                if alpha < 26 {
                    continue;
                }
                let blend = |new: u8, old: u8| {
                    let (new, old, alpha) = (u16::from(new), u16::from(old), u16::from(alpha));
                    ((new * alpha + old * (255 - alpha)) / 255) as u8
                };
                let (left, top) = ((part.to[0] + x) * SCALE, (part.to[1] + y) * SCALE);
                for row in top..top + SCALE {
                    for column in left..left + SCALE {
                        let to = (row * WIDTH * SCALE + column) * 4;
                        for (channel, new) in [r, g, b].into_iter().enumerate() {
                            rgba[to + channel] = blend(new, rgba[to + channel]);
                        }
                        rgba[to + 3] = 255;
                    }
                }
            }
        }
    }
    Frame {
        width: WIDTH * SCALE,
        height: HEIGHT * SCALE,
        rgba,
    }
}

/// Atoll's own plain figure, for an NPC without a skin.
fn plain() -> Image {
    let mut rgba = vec![0; SKIN * SKIN * 4];
    let mut fill = |[u, v]: [usize; 2], [w, h]: [usize; 2], color: [u8; 3]| {
        for (x, y) in (v..v + h).flat_map(|y| (u..u + w).map(move |x| (x, y))) {
            let at = (y * SKIN + x) * 4;
            rgba[at..at + 3].copy_from_slice(&color);
            rgba[at + 3] = 255;
        }
    };
    let (skin, hair, shirt, trousers, shoes) = (
        [198, 150, 118],
        [74, 58, 49],
        [58, 122, 132],
        [66, 72, 92],
        [44, 46, 58],
    );
    fill([8, 8], [8, 8], skin);
    fill([8, 8], [8, 2], hair);
    fill([9, 12], [2, 1], [240, 240, 240]);
    fill([13, 12], [2, 1], [240, 240, 240]);
    fill([10, 12], [1, 1], hair);
    fill([13, 12], [1, 1], hair);
    fill([20, 20], [8, 12], shirt);
    for arm in [[44, 20], [36, 52]] {
        fill(arm, [4, 12], skin);
        fill(arm, [4, 4], shirt);
    }
    for leg in [[4, 20], [20, 52]] {
        fill(leg, [4, 12], trousers);
        fill([leg[0], leg[1] + 10], [4, 2], shoes);
    }
    Image {
        width: 64,
        height: 64,
        rgba,
    }
}

#[component]
pub(super) fn Figure(skin: Value, slim: bool) -> Element {
    let cms = use_context::<Cms>();
    let hash = skin["hash"].as_str().unwrap_or_default().to_owned();
    let drawn = use_resource(use_reactive!(|hash, slim| async move {
        if hash.is_empty() {
            return Ok(Shared::new(front(&plain(), slim)));
        }
        let bytes = (cms.session.client)()
            .asset_bytes(&hash)
            .await
            .map_err(|_| "The skin could not be loaded.")?;
        let image = decode_png(&bytes).ok_or("This file is not a picture.")?;
        if (image.width, image.height) != (64, 64) {
            return Err("A skin is a picture of 64 by 64 pixels. Choose another file.");
        }
        Ok(Shared::new(front(&image, slim)))
    }));
    match drawn() {
        None => rsx! { p { role:"status", "Drawing the skin…" } },
        Some(Err(words)) => rsx! { p { class:"ui-field-error", role:"alert", "{words}" } },
        Some(Ok(frame)) => rsx! {
            div { class:"ce-figure", role:"img",
                aria_label:if skin["hash"].is_string() { "The figure with its skin" } else { "A plain figure. Choose a skin to change it" },
                Pixels { frame } }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(image: &mut Image, [u, v]: [usize; 2], color: [u8; 4]) {
        let at = (v * SKIN + u) * 4;
        image.rgba[at..at + 4].copy_from_slice(&color);
    }

    #[test]
    fn the_front_shows_both_layers_and_both_arm_widths() {
        let mut skin = plain();
        paint(&mut skin, [8, 8], [1, 2, 3, 255]);
        paint(&mut skin, [41, 8], [9, 8, 7, 255]);
        paint(&mut skin, [44, 20], [200, 0, 0, 255]);
        paint(&mut skin, [36, 52], [0, 0, 200, 255]);
        let wide = front(&skin, false);
        assert_eq!((wide.width, wide.height), (128, 256));
        // The skin under a hole of the hat, and the hat over the skin.
        assert_eq!(wide.pixel(4 * SCALE, 0), [1, 2, 3, 255]);
        assert_eq!(wide.pixel(5 * SCALE, 0), [9, 8, 7, 255]);
        // The right arm is on our left.
        assert_eq!(wide.pixel(0, 8 * SCALE), [200, 0, 0, 255]);
        assert_eq!(wide.pixel(12 * SCALE, 8 * SCALE), [0, 0, 200, 255]);
        let slim = front(&skin, true);
        assert_eq!(slim.pixel(0, 8 * SCALE), [0; 4]);
        assert_eq!(slim.pixel(SCALE, 8 * SCALE), [200, 0, 0, 255]);
        assert_eq!(slim.pixel(15 * SCALE, 8 * SCALE), [0; 4]);
        assert_eq!(wide.pixel(15 * SCALE, 8 * SCALE)[3], 255);
    }
}
