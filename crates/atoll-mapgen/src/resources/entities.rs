//! Still poses for blocks that the client assembles outside its model JSON.
//! Beds, signs and flower pots in 26.4.1 already have complete block models.
//! Keep all textures on the ordinary, dependency-tracked resource path.

use std::sync::Arc;

use atoll_model::Direction::{self, *};

use super::{
    Bake, BlockState, Builder, Fault, MAX_QUADS, Quad, Texture, file,
    geometry::{Point, corners, turn},
    label,
};

// Unfold a cuboid on an entity sheet. Coordinates are in the original sheet's
// units so packs that replace it at an integer multiple still line up.
fn net(
    [u, v]: [f32; 2],
    [w, h, d]: Point,
    [width, height]: [f32; 2],
) -> impl Fn(Direction) -> [f32; 4] {
    move |side| {
        let [x, y, a, b] = match side {
            North => [d, d, w, h],
            South => [2. * d + w, d, w, h],
            East => [0., d, d, h],
            West => [d + w, d, d, h],
            Up => [d, 0., w, d],
            Down => [d + w, 0., w, d],
        };
        [
            (u + x) / width,
            (v + y) / height,
            (u + x + a) / width,
            (v + y + b) / height,
        ]
    }
}

fn yaw(state: &BlockState) -> f32 {
    // All parts face north at rest. A standing banner's rotation 0 faces south.
    match state.properties.get("facing").map(String::as_str) {
        Some("north") => 0.,
        Some("east") => -90.,
        Some("south") => 180.,
        Some("west") => 90.,
        _ => state
            .properties
            .get("rotation")
            .and_then(|v| v.parse::<u8>().ok())
            .map_or(0., |r| 180. - f32::from(r % 16) * 22.5),
    }
}

impl Builder<'_> {
    fn skin(&mut self, name: &str) -> Bake<Arc<Texture>> {
        let path = file(name, "textures", ".png");
        self.assets
            .sprite(&path)
            .ok_or_else(|| Fault::Missing(label(&path)))
    }

    fn cuboid(
        &mut self,
        texture: &Arc<Texture>,
        from: Point,
        to: Point,
        rect: impl Fn(Direction) -> [f32; 4],
    ) -> Bake<()> {
        if self.quads.len() + 6 > MAX_QUADS {
            return Err(Fault::Oversized);
        }
        let from = from.map(|p| p / 16.);
        let to = to.map(|p| p / 16.);
        for side in [North, South, East, West, Up, Down] {
            let [u, v, r, b] = rect(side);
            self.quads.push(Quad {
                positions: corners(side, from, to),
                uv: [[u, v], [u, b], [r, b], [r, v]],
                cull: None,
                tinted: false,
                dye: None,
                water: false,
                texture: texture.clone(),
                pass: texture.pass,
            });
        }
        Ok(())
    }

    pub(super) fn entity(&mut self, kind: &str, state: &BlockState) -> Bake<()> {
        if kind.len() > 128 || !kind.bytes().all(|c| c.is_ascii_lowercase() || c == b'_') {
            return Err(Fault::NoGeometry(label(kind)));
        }
        let first = self.quads.len();
        match kind {
            "chest" | "trapped_chest" | "ender_chest" => self.chest(kind, state)?,
            "bell" => {
                // The JSON contains only the support.
                let bell = self.skin("entity/bell/bell_body")?;
                self.cuboid(
                    &bell,
                    [5., 6., 5.],
                    [11., 13., 11.],
                    net([0., 0.], [6., 7., 6.], [32.; 2]),
                )?;
                self.cuboid(
                    &bell,
                    [4., 4., 4.],
                    [12., 6., 12.],
                    net([0., 13.], [8., 2., 8.], [32.; 2]),
                )?;
            }
            "decorated_pot" => {
                let clay = self.skin("entity/decorated_pot/decorated_pot_side")?;
                self.cuboid(&clay, [1., 0., 1.], [15., 13., 15.], |_| {
                    [1. / 16., 0., 15. / 16., 1.]
                })?;
                self.cuboid(&clay, [5., 13., 5.], [11., 15., 11.], |_| {
                    [0.25, 0.25, 0.75, 0.5]
                })?;
                let rim = self.skin("entity/decorated_pot/decorated_pot_base")?;
                self.cuboid(&rim, [4., 15., 4.], [12., 16., 12.], |side| match side {
                    Up | Down => [0.25, 0., 0.5, 0.25],
                    _ => [0., 0.25, 0.25, 0.375],
                })?;
            }
            _ if kind.ends_with("copper_chest") => self.chest(kind, state)?,
            _ if kind.ends_with("_banner") => self.banner(kind)?,
            _ if kind.ends_with("_head") || kind.ends_with("_skull") => self.head(kind)?,
            _ if kind.ends_with("shulker_box") => {
                let sprite = self.skin(&format!("block/{kind}"))?;
                self.cuboid(&sprite, [0.; 3], [16.; 3], |_| [0., 0., 1., 1.])?;
            }
            _ => return Err(Fault::NoGeometry(label(kind))),
        }
        let angle = yaw(state);
        self.hash.update(&angle.to_le_bytes());
        for quad in &mut self.quads[first..] {
            quad.positions = quad
                .positions
                .map(|p| turn(p.map(|v| v - 0.5), [0., angle, 0.]).map(|v| v + 0.5));
        }
        Ok(())
    }

    fn chest(&mut self, kind: &str, state: &BlockState) -> Bake<()> {
        let material = match kind.strip_prefix("waxed_").unwrap_or(kind) {
            "chest" => "normal",
            "trapped_chest" => "trapped",
            "ender_chest" => "ender",
            "copper_chest" => "copper",
            "exposed_copper_chest" => "copper_exposed",
            "weathered_copper_chest" => "copper_weathered",
            "oxidized_copper_chest" => "copper_oxidized",
            _ => return Err(Fault::NoGeometry(label(kind))),
        };
        // Join both halves at the block boundary and share a single latch.
        let (lo, hi, latch): (f32, f32, f32) =
            match state.properties.get("type").map(String::as_str) {
                Some("left") => (1., 16., 16.),
                Some("right") => (0., 15., 0.),
                _ => (1., 15., 8.),
            };
        self.hash.update(&latch.to_le_bytes());
        let chest = self.skin(&format!("entity/chest/{material}"))?;
        self.cuboid(
            &chest,
            [lo, 0., 1.],
            [hi, 10., 15.],
            net([0., 19.], [14., 10., 14.], [64.; 2]),
        )?;
        self.cuboid(
            &chest,
            [lo, 10., 1.],
            [hi, 14., 15.],
            net([0., 0.], [14., 5., 14.], [64.; 2]),
        )?;
        self.cuboid(
            &chest,
            [(latch - 1.).max(lo), 7., 0.],
            [(latch + 1.).min(hi), 11., 1.],
            net([0., 0.], [2., 4., 1.], [64.; 2]),
        )
    }

    fn banner(&mut self, kind: &str) -> Bake<()> {
        let cloth = self.skin("entity/banner/banner_base")?;
        let (color, z, y) = if let Some(color) = kind.strip_suffix("_wall_banner") {
            (color, 14., 14.)
        } else {
            // The caller has already checked the suffix.
            let color = kind.trim_end_matches("_banner");
            self.cuboid(&cloth, [7., 0., 7.], [9., 28., 9.], |_| {
                [44. / 64., 2. / 64., 46. / 64., 40. / 64.]
            })?;
            (color, 8., 28.)
        };
        self.cuboid(&cloth, [1., y, z - 1.], [15., y + 1., z + 1.], |_| {
            [2. / 64., 42. / 64., 22. / 64., 44. / 64.]
        })?;
        // Use the pack's wool color as the dye, without making a new sprite
        // containing client pixels. The wire format already carries RGB tint.
        let first = self.quads.len();
        self.cuboid(&cloth, [1.5, y - 26., z - 1.5], [14.5, y, z - 1.], |_| {
            [1. / 64., 1. / 64., 21. / 64., 41. / 64.]
        })?;
        let wool = file(&format!("block/{color}_wool"), "textures", ".png");
        if let Some(sprite) = self.assets.sprite(&wool) {
            let [r, g, b, _] = sprite.average;
            self.hash.update(sprite.id.to_string().as_bytes());
            for face in &mut self.quads[first..] {
                face.dye = Some([r, g, b]);
            }
        }
        Ok(())
    }

    fn head(&mut self, kind: &str) -> Bake<()> {
        let wall = kind.contains("_wall_");
        let (path, height) = match kind.replace("_wall_", "_").as_str() {
            "skeleton_skull" => ("skeleton/skeleton", 32.),
            "wither_skeleton_skull" => ("skeleton/wither_skeleton", 32.),
            "creeper_head" => ("creeper/creeper", 32.),
            "player_head" => ("player/wide/steve", 64.),
            "zombie_head" => ("zombie/zombie", 64.),
            "piglin_head" => ("piglin/piglin", 64.),
            "dragon_head" => ("enderdragon/dragon", 256.),
            _ => return Err(Fault::NoGeometry(label(kind))),
        };
        let sprite = self.skin(&format!("entity/{path}"))?;
        let (y, z) = if wall { (4., 8.) } else { (0., 4.) };
        let uv = if height == 256. {
            net([112., 30.], [16.; 3], [256.; 2])
        } else {
            net([0., 0.], [8.; 3], [64., height])
        };
        self.cuboid(&sprite, [4., y, z], [12., y + 8., z + 8.], uv)
    }
}
