//! The Java item, editable project and software views share these face layouts.
use std::collections::BTreeMap;

use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::art::Tile;

#[derive(Clone, Copy)]
pub(super) enum Side {
    North,
    South,
    West,
    East,
    Up,
    Down,
}
use Side::*;

#[derive(Clone, Copy)]
pub(super) struct Patch {
    pub(super) tile: &'static Tile,
    u: i32,
    v: i32,
    mirror_u: bool,
}

impl Tile {
    pub(super) const fn at(&'static self, u: i32, v: i32) -> Patch {
        Patch {
            tile: self,
            u,
            v,
            mirror_u: false,
        }
    }
}

impl Patch {
    pub(super) fn mirrored(self) -> Self {
        Self {
            mirror_u: true,
            ..self
        }
    }
}

pub(super) struct Cuboid {
    name: &'static str,
    pub(super) from: [f64; 3],
    pub(super) to: [f64; 3],
    faces: [Option<Patch>; 6],
    pub(super) light: u8,
    pub(super) angle: f64,
}

impl Cuboid {
    pub(super) fn centre(&self) -> [f64; 3] {
        std::array::from_fn(|i| (self.from[i] + self.to[i]) * 0.5)
    }

    pub(super) fn paint(&mut self, side: Side, patch: Patch) {
        self.faces[side as usize] = Some(patch);
    }

    pub(super) fn omit(&mut self, side: Side) {
        self.faces[side as usize] = None;
    }

    pub(super) fn face(&self, side: Side) -> Option<(&'static Tile, [i32; 4])> {
        let Patch {
            tile,
            u,
            v,
            mirror_u,
        } = self.faces[side as usize]?;
        let [w, h, d] = std::array::from_fn(|i| (self.to[i] - self.from[i]).round() as i32);
        let (width, height) = match side {
            North | South => (w, h),
            West | East => (d, h),
            Up | Down => (w, d),
        };
        let (left, right) = if mirror_u {
            (u + width, u)
        } else {
            (u, u + width)
        };
        Some((tile, [left, v, right, v + height]))
    }
}

#[derive(Default)]
pub(super) struct Model {
    pub(super) cubes: Vec<Cuboid>,
}

impl Model {
    pub(super) fn add(
        &mut self,
        name: &'static str,
        from: [f64; 3],
        size: [i32; 3],
        patch: Patch,
    ) -> &mut Cuboid {
        self.cubes.push_mut(Cuboid {
            name,
            from,
            to: std::array::from_fn(|i| from[i] + f64::from(size[i])),
            faces: [Some(patch); 6],
            light: 0,
            angle: 0.,
        })
    }

    pub(super) fn textures(&self) -> BTreeMap<&'static str, &'static Tile> {
        self.cubes
            .iter()
            .flat_map(|part| part.faces.into_iter().flatten())
            .map(|p| (p.tile.name, p.tile))
            .collect()
    }

    fn elements(&self, editor: bool) -> Vec<Value> {
        let indices: BTreeMap<_, _> = self
            .textures()
            .into_keys()
            .enumerate()
            .map(|(index, name)| (name, index))
            .collect();
        self.cubes
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let mut element = json!({"from": part.from, "to": part.to});
                if editor {
                    element["uuid"] = json!(uuid(i));
                    element["type"] = json!("cube");
                    element["name"] = json!(part.name);
                    element["origin"] = json!([8, 8, 8]);
                    element["box_uv"] = json!(false);
                }
                if part.light > 0 {
                    element["light_emission"] = json!(part.light);
                }
                if part.angle != 0. {
                    let pivot = part.centre();
                    if editor {
                        element["origin"] = json!(pivot);
                        element["rotation"] = json!([0, 0, part.angle]);
                    } else {
                        element["rotation"] = json!({"origin":pivot,"axis":"z","angle":part.angle});
                    }
                }
                for (name, side) in [
                    ("north", North),
                    ("south", South),
                    ("west", West),
                    ("east", East),
                    ("up", Up),
                    ("down", Down),
                ] {
                    if let Some((tile, uv)) = part.face(side) {
                        let texture = if editor {
                            json!(indices[tile.name])
                        } else {
                            json!(format!("#{}", tile.name))
                        };
                        element["faces"][name] = json!({"uv":uv, "texture":texture});
                    }
                }
                element
            })
            .collect()
    }

    pub(super) fn java(&self, display: Value) -> Value {
        let mut textures = json!({});
        for name in self.textures().keys() {
            textures[name] = json!(format!("ghost_house:item/{name}"));
        }
        let first = self
            .cubes
            .first()
            .and_then(|part| part.faces[North as usize])
            .map(|p| p.tile.name);
        if let Some(name) = first {
            textures["particle"] = json!(format!("#{name}"));
        }
        json!({"textures":textures, "elements":self.elements(false), "display":display})
    }

    pub(super) fn project(&self, display: Value) -> Result<Value> {
        let mut textures = Vec::new();
        for (i, (name, tile)) in self.textures().into_iter().enumerate() {
            let png = tile.image().png()?;
            textures.push(json!({"uuid":uuid(self.cubes.len() + i),"id":i.to_string(),
                "name":format!("{name}.png"), "width":16,"height":16,
                "uv_width":16,"uv_height":16,"internal":true,
                "source":format!("data:image/png;base64,{}", STANDARD.encode(png))}));
        }
        Ok(json!({
            "meta":{"format_version":"4.10","model_format":"java_block","box_uv":false},
            "name":"Ghost","resolution":{"width":16,"height":16},
            "textures":textures, "elements":self.elements(true),
            "outliner": (0..self.cubes.len()).map(uuid).collect::<Vec<_>>(),
            "display":display
        }))
    }
}

fn uuid(index: usize) -> String {
    format!("dc2a6386-8a09-4054-8e05-{index:012x}")
}
