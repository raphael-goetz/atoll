//! One description of the boxes for the editable project, Java item and proof views.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Axis {
    X,
    Z,
}

#[derive(Clone, Copy)]
pub(super) struct Turn {
    axis: Axis,
    degrees: f64,
    pivot: [f64; 3],
}

impl Turn {
    pub(super) fn vector(self, mut v: [f64; 3], inverse: bool) -> [f64; 3] {
        let [a, b] = match self.axis {
            Axis::X => [1, 2],
            Axis::Z => [0, 1],
        };
        let angle = self.degrees.to_radians();
        let (s, c) = if inverse { -angle } else { angle }.sin_cos();
        (v[a], v[b]) = (c * v[a] - s * v[b], s * v[a] + c * v[b]);
        v
    }

    pub(super) fn point(self, p: [f64; 3]) -> [f64; 3] {
        let v = self.vector(std::array::from_fn(|i| p[i] - self.pivot[i]), false);
        std::array::from_fn(|i| v[i] + self.pivot[i])
    }
}

pub(super) struct Cuboid {
    pub(super) name: &'static str,
    pub(super) from: [f64; 3],
    pub(super) to: [f64; 3],
    pub(super) tile: usize,
    pub(super) light: u8,
    pub(super) turn: Option<Turn>,
}

impl Cuboid {
    pub(super) fn tilt(&mut self, axis: Axis, degrees: f64) {
        let pivot = std::array::from_fn(|i| (self.from[i] + self.to[i]) / 2.);
        self.turn = Some(Turn {
            axis,
            degrees,
            pivot,
        });
    }

    // Swing from the top of a hanging strip or finger, returning its new tip.
    pub(super) fn hang(&mut self, axis: Axis, degrees: f64) -> [f64; 3] {
        let pivot = [
            (self.from[0] + self.to[0]) / 2.,
            self.to[1],
            (self.from[2] + self.to[2]) / 2.,
        ];
        let turn = Turn {
            axis,
            degrees,
            pivot,
        };
        self.turn = Some(turn);
        turn.point([pivot[0], self.from[1], pivot[2]])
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
        to: [f64; 3],
        tile: usize,
    ) -> &mut Cuboid {
        self.cubes.push_mut(Cuboid {
            name,
            from,
            to,
            tile,
            light: 0,
            turn: None,
        })
    }

    // Each atlas has four columns and four rows. Blockbench uses the project's
    // pixel grid, Java uses 16 units regardless of the resolution.
    fn elements(&self, editor: bool) -> Vec<Value> {
        self.cubes
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let [u, v] = [(part.tile % 4) * 4, (part.tile / 4) * 4];
                let unit = if editor { 8 } else { 1 };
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
                if let Some(Turn {
                    axis,
                    degrees,
                    pivot,
                }) = part.turn
                {
                    if editor {
                        element["origin"] = json!(pivot);
                        element["rotation"] = match axis {
                            Axis::X => json!([degrees, 0, 0]),
                            Axis::Z => json!([0, 0, degrees]),
                        };
                    } else {
                        let name = match axis {
                            Axis::X => "x",
                            Axis::Z => "z",
                        };
                        element["rotation"] = json!({"origin":pivot,"axis":name,"angle":degrees});
                    }
                }
                let face = json!({"uv":[u*unit,v*unit,(u+4)*unit,(v+4)*unit],
                "texture": if editor {json!(0)} else {json!("#surface")}});
                for side in ["up", "down", "north", "south", "east", "west"] {
                    element["faces"][side] = face.clone();
                }
                element
            })
            .collect()
    }

    pub(super) fn java(&self, atlas: &str, display: Value) -> Value {
        json!({"textures":{"surface":format!("ghost_house:item/{atlas}"),"particle":"#surface"},
               "elements":self.elements(false), "display":display})
    }

    pub(super) fn project(&self, png: &[u8], display: Value) -> Value {
        json!({
            "meta":{"format_version":"4.10","model_format":"java_block","box_uv":false},
            "name":"The mourner","resolution":{"width":128,"height":128},
            "textures":[{"uuid":uuid(self.cubes.len()),"id":"0","name":"shroud.png",
                "width":128,"height":128,"uv_width":128,"uv_height":128,"internal":true,
                "source":format!("data:image/png;base64,{}", STANDARD.encode(png))}],
            "elements":self.elements(true),
            "outliner": (0..self.cubes.len()).map(uuid).collect::<Vec<_>>(),
            "display":display
        })
    }
}

fn uuid(index: usize) -> String {
    format!("dc2a6386-8a09-4054-8e05-{index:012x}")
}
