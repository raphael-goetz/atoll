//! Run the game's layout for each independent group. It supplies both the
//! half-pixel origin and the component style of every painted run. Isolating
//! groups keeps the rest visible while one picker is incomplete.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    Glyph, GlyphMetrics, HudPaint, HudPreview, HudRegistry, RegisteredFont, RegisteredHud,
    bitmap_advance,
    rich_text::{Template, Value as Sample, Values},
};
use dioxus::prelude::*;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};

use super::{Form, at, items, words};
use crate::{
    content::{Shared, model::decode_png, raster::Frame},
    kraken::{
        Cms,
        editor::controls::{Face, Faces, Language, picker::use_names},
        picture::Pixels,
        review::rich,
    },
};

type Fonts = BTreeMap<String, Face>;
type Images = BTreeMap<String, Shared<Frame>>;

fn references(item: &Value) -> Vec<&Value> {
    let mut refs = Vec::new();
    if let Some(glyph) = item.get("glyph") {
        refs.push(glyph);
    }
    for part in item["parts"].as_array().into_iter().flatten() {
        for name in ["glyph", "filled", "empty"] {
            if let Some(glyph) = part.get(name) {
                refs.push(glyph);
            }
        }
    }
    refs
}

fn glyph<'a>(faces: &'a Fonts, reference: &Value) -> Option<&'a Value> {
    faces.get(reference["font"].as_str()?)?.payload["glyphs"].get(reference["glyph"].as_str()?)
}

fn use_images(hashes: Vec<String>) -> Resource<Images> {
    let cms = use_context::<Cms>();
    use_resource(use_reactive((&hashes,), move |(hashes,)| async move {
        let client = (cms.session.client)();
        let requests = hashes.into_iter().map(|hash| {
            let client = client.clone();
            async move {
                let bytes = client.asset_bytes(&hash).await.ok()?;
                let image = decode_png(&bytes)?;
                if !(1..=256).contains(&image.width) || !(1..=256).contains(&image.height) {
                    return None;
                }
                Some((
                    hash,
                    Shared::new(Frame {
                        width: image.width as usize,
                        height: image.height as usize,
                        rgba: image.rgba,
                    }),
                ))
            }
        });
        stream::iter(requests)
            .buffer_unordered(4)
            .filter_map(std::future::ready)
            .collect::<Images>()
            .await
    }))
}

fn advance(glyph: &Glyph, images: &Images) -> Option<i32> {
    match glyph {
        Glyph::Space { advance } => Some(i32::from(*advance)),
        Glyph::Bitmap { source, height, .. } => {
            let frame = &images.get(&source.hash.to_string())?.0;
            let ink = frame
                .rgba
                .chunks_exact(4)
                .enumerate()
                .filter(|(_, pixel)| pixel[3] != 0)
                .map(|(i, _)| (i % frame.width + 1) as u32)
                .max()
                .unwrap_or_default();
            bitmap_advance(ink, frame.height as u32, *height).ok()
        }
    }
}

/// Temporary character assignments are private to the in-memory layout.
/// Neither the draft nor the release allocator receives them.
fn fonts_for(item: &Value, faces: &Fonts, images: &Images) -> Option<Vec<RegisteredFont>> {
    let mut fonts = BTreeMap::new();
    for reference in references(item) {
        let id = reference["font"].as_str()?.parse().ok()?;
        let name = reference["glyph"].as_str()?;
        let index = fonts.len();
        let font = fonts.entry(id).or_insert(RegisteredFont {
            id,
            key: format!("preview:font{index}").parse().ok()?,
            glyphs: BTreeMap::new(),
        });
        if !font.glyphs.contains_key(name) {
            let glyph: Glyph = serde_json::from_value(glyph(faces, reference)?.clone()).ok()?;
            let metrics = GlyphMetrics {
                character: char::from_u32(0xe000 + font.glyphs.len() as u32)?,
                advance: advance(&glyph, images)?,
                glyph,
            };
            font.glyphs.insert(name.to_owned(), metrics);
        }
    }
    Some(fonts.into_values().collect())
}

fn samples(item: &Value) -> Values {
    let mut values = Values::new();
    for part in item["parts"].as_array().into_iter().flatten() {
        if let Some(text) = part["packaged"].as_str()
            && let Ok(template) = Template::parse(text)
        {
            values.extend(words::samples(&template));
        }
        let max = part["maximum"].as_i64().unwrap_or(20);
        for (field, sample) in [
            ("value", 12.min(max)),
            ("maximum", part["value"].as_i64().unwrap_or(0).max(20)),
        ] {
            if let Some(binding) = part[field].as_str() {
                values.insert(binding.into(), Sample::Int(sample));
            }
        }
    }
    values
}

fn layout(
    id: &str,
    width: u16,
    item: &Value,
    locale: &str,
    faces: &Fonts,
    images: &Images,
) -> Option<HudPreview> {
    let mut hud = json!({"width":width});
    hud[if item.get("parts").is_some() {
        "elements"
    } else {
        "layers"
    }] = json!([item]);
    let hud = RegisteredHud {
        id: id.parse().ok()?,
        key: "preview:display".parse().ok()?,
        hud: serde_json::from_value(hud).ok()?,
    };
    let id = hud.id;
    HudRegistry::for_preview(hud, fonts_for(item, faces, images)?)
        .ok()?
        .preview(id, locale, &samples(item))
        .ok()
}

// One simulated 320 × 180 viewport. Titles are enlarged by the client.
const WIDTH: f64 = 320.;
const HEIGHT: f64 = 180.;
#[derive(Clone, Copy, PartialEq)]
struct Line {
    left: f64,
    baseline: f64,
    scale: f64,
}

fn line(surface: &str, width: u16) -> Line {
    let (baseline, scale) = match surface {
        "title" => (78., 4.),
        "subtitle" => (105., 2.),
        "sidebar" => (90., 1.),
        "boss_bar" => (12., 1.),
        _ => (139., 1.),
    };
    let extent = scale * f64::from(width);
    let left = if surface == "sidebar" {
        WIDTH - 3. - extent
    } else {
        (WIDTH - extent) / 2.
    };
    Line {
        left,
        baseline,
        scale,
    }
}

fn vertical(item: &Value) -> Option<&'static str> {
    if item.get("glyph").is_some() {
        Some("/y")
    } else if item["parts"]
        .as_array()
        .is_some_and(|p| p.len() == 1 && p[0]["kind"] == "icon")
    {
        Some("/parts/0/y")
    } else {
        None
    }
}

fn shifted(mut item: Value, [dx, dy]: [i32; 2]) -> Value {
    let offset = |v: &Value, d: i32| {
        (v.as_i64().unwrap_or_default().saturating_add(i64::from(d)))
            .clamp(i16::MIN.into(), i16::MAX.into())
    };
    if dx != 0 {
        item["x"] = json!(offset(&item["x"], dx));
    }
    if dy != 0
        && let Some(path) = vertical(&item)
    {
        let next = json!(offset(item.pointer(path).unwrap_or(&Value::Null), dy));
        if path == "/y" {
            item["y"] = next;
        } else {
            item["parts"][0]["y"] = next;
        }
    }
    item
}

#[derive(Clone, Copy)]
struct Drag {
    pointer: i32,
    start: [f64; 2],
    scale: f64,
    tick: u64,
}

impl Drag {
    fn delta(self, x: f64, y: f64) -> [i32; 2] {
        [
            ((x - self.start[0]) / self.scale).round() as i32,
            ((y - self.start[1]) / self.scale).round() as i32,
        ]
    }
}

fn capture(_id: &str, _pointer: i32) -> f64 {
    #[cfg(target_arch = "wasm32")]
    if let Some(doc) = web_sys::window().and_then(|w| w.document())
        && let Some(button) = doc.get_element_by_id(_id)
        && let Some(stage) = doc.get_element_by_id("kr-hud-screen")
    {
        let _ = button.set_pointer_capture(_pointer);
        return stage.get_bounding_client_rect().width().max(1.) / WIDTH;
    }
    1.
}

#[derive(Clone, PartialEq)]
struct Paint {
    x: f64,
    y: f64,
    height: f64,
    content: Value,
    frame: Option<Shared<Frame>>,
}

fn paints(preview: HudPreview, images: &Images) -> Vec<Paint> {
    preview
        .runs
        .into_iter()
        .enumerate()
        .filter_map(|(i, run)| {
            let x = f64::from(run.x);
            match run.paint {
                HudPaint::Space => None,
                HudPaint::Text { .. } => Some(Paint {
                    x,
                    y: -8.,
                    height: 9.,
                    content: preview.component["extra"][i].clone(),
                    frame: None,
                }),
                HudPaint::Bitmap {
                    height,
                    source,
                    ascent,
                } => Some(Paint {
                    x,
                    y: -f64::from(ascent),
                    height: f64::from(height),
                    content: Value::Null,
                    frame: Some(images.get(&source.hash.to_string())?.clone()),
                }),
            }
        })
        .collect()
}

#[component]
fn Group(
    form: Form,
    path: String,
    mut picked: Signal<String>,
    active: bool,
    writable: bool,
    label: String,
    line: Line,
    runs: Vec<Paint>,
) -> Element {
    let mut body = form.body;
    let mut drag = use_signal(|| None::<Drag>);
    let mut delta = use_signal(|| [0, 0]);
    let [dx, dy] = delta();
    let can_move_down = vertical(&at(&form, &path)).is_some();
    let apply = {
        let path = path.clone();
        let form = form.clone();
        use_callback(move |delta: [i32; 2]| {
            if writable {
                let item = at(&form, &path);
                if item.is_object() {
                    body.write().set(&path, shifted(item, delta));
                }
            }
        })
    };
    rsx! {
        for (i,paint) in runs.iter().enumerate(){
            {
                let id=format!("{}-run-{i}",form.id(&path));
                let left=100.*(line.left+line.scale*(paint.x+f64::from(dx)))/WIDTH;
                let top=100.*(line.baseline+line.scale*(paint.y+f64::from(dy)))/HEIGHT;
                let size=100.*line.scale*paint.height/WIDTH;
                rsx!{
                    button {key:"{i}",r#type:"button",class:"ce-hud-run",id:id.clone(),disabled:!writable,
                        left:"{left}%",top:"{top}%",font_size:"{size}cqw",
                        aria_label:label.clone(),aria_pressed:active.to_string(),aria_describedby:"kr-hud-help",
                        tabindex:if i==0 {"0"}else{"-1"},
                        onclick:{let path=path.clone();move |_|picked.set(path.clone())},
                        onpointerdown:{
                            let path=path.clone();
                            move |event:PointerEvent|{
                                if !event.is_primary() || !writable {return}
                                event.prevent_default();
                                picked.set(path.clone());
                                crate::maps::focus(&id);
                                let point=event.client_coordinates();
                                drag.set(Some(Drag{pointer:event.pointer_id(),start:[point.x,point.y],
                                    scale:capture(&id,event.pointer_id())*line.scale,tick:body.peek().tick}));
                            }
                        },
                        onpointermove:move |event|{
                            if let Some(start)=*drag.peek() && start.pointer==event.pointer_id(){
                                let p=event.client_coordinates();
                                delta.set(start.delta(p.x,if can_move_down {p.y}else{start.start[1]}));
                            }
                        },
                        onpointerup:move |event|{
                            if !event.is_primary(){return}
                            let start=drag.write().take();
                            delta.set([0,0]);
                            let tick=body.peek().tick;
                            if let Some(start)=start && start.pointer==event.pointer_id() && start.tick==tick {
                                let p=event.client_coordinates();
                                apply.call(start.delta(p.x,p.y));
                            }
                        },
                        onpointercancel:move |_|{drag.set(None);delta.set([0,0]);},
                        onkeydown:{
                            let path=path.clone();
                            move |event:KeyboardEvent|{
                                if !event.modifiers().is_empty(){return}
                                let step=match event.key(){
                                    Key::ArrowLeft=>[-1,0], Key::ArrowRight=>[1,0],
                                    Key::ArrowUp if can_move_down=>[0,-1],Key::ArrowDown if can_move_down=>[0,1],
                                    Key::Escape=>{drag.set(None);delta.set([0,0]);return}
                                    _=>return,
                                };
                                event.prevent_default();
                                event.stop_propagation();
                                picked.set(path.clone());
                                apply.call(step);
                            }
                        },
                        if let Some(frame)=&paint.frame{ Pixels {frame:frame.clone()} }
                        else {{rich(&paint.content)}}
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Screen(
    form: Form,
    id: String,
    picked: Signal<String>,
    active: String,
    writable: bool,
) -> Element {
    let doc = at(&form, "");
    let mut locale = use_context::<Language>().0();
    if locale.is_empty() {
        locale = words::languages(&doc)
            .into_iter()
            .next()
            .unwrap_or_else(|| "en".into());
    }
    let choices = items(&doc);
    let fonts = use_context::<Faces>().0;
    let faces = fonts.read();
    let refs = choices
        .iter()
        .filter_map(|c| doc.pointer(&c.id))
        .flat_map(references)
        .collect::<Vec<_>>();
    let ids = refs
        .iter()
        .filter_map(|r| r["font"].as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    use_names(&form, ids.into_iter().collect());
    let hashes = refs
        .iter()
        .filter_map(|r| {
            glyph(&faces, r)?["source"]["hash"]
                .as_str()
                .map(str::to_owned)
        })
        .collect::<BTreeSet<_>>();
    let pictures = use_images(hashes.into_iter().collect());
    let empty = Images::new();
    let loaded = pictures.read();
    let images = loaded.as_ref().unwrap_or(&empty);
    let width = doc["width"].as_u64().unwrap_or(182).clamp(1, 4096) as u16;
    let surface = doc["surface"].as_str().unwrap_or("action_bar");
    let line = line(surface, width);
    let mut incomplete = false;
    let mut remaining = 512;
    let mut groups = Vec::new();
    for choice in choices {
        let item = doc.pointer(&choice.id).unwrap_or(&Value::Null);
        let Some(preview) = layout(&id, width, item, &locale, &faces, images) else {
            incomplete = true;
            continue;
        };
        let runs = paints(preview, images);
        if runs.len() > remaining {
            incomplete = true;
            break;
        }
        remaining -= runs.len();
        groups.push((choice, runs));
    }
    rsx! {
        div {class:"ce-hud",id:"kr-hud-screen",role:"group",aria_label:"Display preview",
            div {class:"ce-hud-guide",top:"{100.*line.baseline/HEIGHT}%",aria_hidden:"true"}
            for (choice,runs) in groups {
                Group {key:"{choice.id}",form:form.clone(),path:choice.id.clone(),picked,active:choice.id==active,
                    writable,label:choice.label,line,runs}
            }
        }
        if incomplete {p {class:"ui-field-help","Some parts cannot be drawn yet. Check their values and pictures. The preview shows up to 512 pieces."}}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_uses_game_pixels_and_only_pictures_move_vertically() {
        let drag = Drag {
            pointer: 1,
            start: [100., 100.],
            scale: 2.,
            tick: 0,
        };
        let d = drag.delta(106., 92.);
        assert_eq!(d, [3, -4]);
        let icon = json!({"x":32766,"parts":[{"kind":"icon","y":1}]});
        let next = shifted(icon, d);
        assert_eq!(next["x"], 32767);
        assert_eq!(next["parts"][0]["y"], -3);
        let line = json!({"parts":[{"kind":"text","packaged":"Hi"}]});
        assert_eq!(shifted(line.clone(), [0, 3]), line);
    }

    #[test]
    fn a_picture_uses_the_last_ink_column_and_the_shifted_baseline() {
        let id = atoll_types::ContentId::generate().to_string();
        let font = atoll_types::ContentId::generate().to_string();
        let hash = "a".repeat(64);
        let item = json!({"glyph":{"font":font,"glyph":"star"},"x":12,"y":3});
        let glyph = json!({"kind":"bitmap","source":{"path":"dock:textures/star.png","hash":hash},"height":8,"ascent":7});
        let faces = Fonts::from([(
            font,
            Face {
                payload: json!({"glyphs":{"star":glyph}}),
                ..Face::default()
            },
        )]);
        let frame = Frame {
            width: 2,
            height: 1,
            rgba: vec![255, 255, 255, 255, 0, 0, 0, 0],
        };
        let images = Images::from([(hash, Shared::new(frame))]);
        let preview = layout(&id, 182, &item, "en", &faces, &images).unwrap();
        let bitmap = preview
            .runs
            .iter()
            .find(|r| matches!(r.paint, HudPaint::Bitmap { .. }))
            .unwrap();
        assert_eq!(bitmap.advance, 9.);
        let painted = paints(preview, &images);
        assert_eq!((painted[0].x, painted[0].y), (12., -4.));
    }

    #[test]
    fn positioned_text_uses_the_games_measured_advance() {
        let id = atoll_types::ContentId::generate().to_string();
        let item = json!({"anchor":"right","x":-4,"parts":[{"kind":"number","value":12}]});
        let screen = layout(&id, 182, &item, "en", &Fonts::new(), &Images::new()).unwrap();
        let run = screen
            .runs
            .iter()
            .find(|r| matches!(r.paint, HudPaint::Text { .. }))
            .unwrap();
        assert_eq!(run.x + run.advance, 178.);
    }
}
