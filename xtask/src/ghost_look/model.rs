//! One description of the boxes for the editable project, Java item and proof views.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub(super) struct Cuboid {
    pub(super) name: &'static str,
    pub(super) from: [f64; 3],
    pub(super) to: [f64; 3],
    pub(super) tile: usize,
    pub(super) light: u8,
}

#[derive(Default)]
pub(super) struct Model {
    pub(super) cubes: Vec<Cuboid>,
}

impl Model {
    pub(super) fn add(&mut self, name: &'static str, from: [f64; 3], to: [f64; 3], tile: usize) {
        self.cubes.push(Cuboid {
            name,
            from,
            to,
            tile,
            light: 0,
        });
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
                let face = json!({"uv":[u*unit,v*unit,(u+4)*unit,(v+4)*unit],
                "texture": if editor {json!(0)} else {json!("#cloth")}});
                for side in ["up", "down", "north", "south", "east", "west"] {
                    element["faces"][side] = face.clone();
                }
                element
            })
            .collect()
    }

    pub(super) fn java(&self, atlas: &str, display: Value) -> Value {
        json!({"textures":{"cloth":format!("ghost_house:item/{atlas}"),"particle":"#cloth"},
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
