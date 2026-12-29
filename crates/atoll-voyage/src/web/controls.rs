//! Attribute-based controls. Native links, text selection and browser scrolling
//! retain their normal behaviour. Pointer events cover pen, mouse and touch.

use super::{
    Host, Result,
    scroll::{Grid, View},
};
use crate::{Out, SCENES};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, Element, Event, HtmlElement, HtmlInputElement, KeyboardEvent, PointerEvent,
};

struct Destination {
    scene: usize,
    key: String,
    element: Element,
    attribute: bool,
    value: Option<String>,
}

#[derive(Default)]
pub(super) struct Controls {
    queue: [Vec<(String, i32)>; 9],
    destinations: Vec<Destination>,
    colours: Vec<(i32, Element)>,
    paint: Option<HtmlElement>,
    grid: Option<Grid>,
    paint_active: bool,
    pub pointer: Option<(i32, i32)>,
    pub down: bool,
    pub tap: bool,
    hover: i32,
    focused: i32,
}

impl Controls {
    fn say(&mut self, scene: usize, key: &str, value: i32) {
        let queue = &mut self.queue[scene];
        if queue.len() < 128 {
            queue.push((key.to_owned(), value));
        }
    }

    pub(super) fn events(&self, scene: usize, active: bool) -> Vec<(&str, i32)> {
        if !active {
            return Vec::new();
        }
        self.queue[scene]
            .iter()
            .map(|(key, value)| (key.as_str(), *value))
            .collect()
    }

    pub(super) fn release(&mut self) {
        self.down = false;
        self.tap = false;
        self.pointer = None;
    }

    pub(super) fn finish(&mut self, i: usize, out: &Out) -> Result<()> {
        self.tap = false;
        self.queue[i].clear();
        for &(key, ref text) in &out.messages {
            if SCENES[i] == "workshop" {
                if key == "colour"
                    && let Ok(n) = text.parse::<i32>()
                {
                    for (pot, button) in &self.colours {
                        pressed(button, *pot == n)?;
                    }
                } else if key == "grid" {
                    let mut values = text.split(',').filter_map(|s| s.parse::<i32>().ok());
                    if let (Some(x), Some(y), Some(w), Some(h)) =
                        (values.next(), values.next(), values.next(), values.next())
                    {
                        self.place(x, y, w, h)?;
                    }
                }
            }
            for dest in &mut self.destinations {
                if dest.scene != i || dest.key != key || dest.value.as_ref() == Some(text) {
                    continue;
                }
                if dest.attribute {
                    dest.element.set_attribute("data-value", text)?;
                } else {
                    dest.element.set_text_content(Some(text));
                }
                dest.value = Some(text.clone());
            }
        }
        Ok(())
    }

    pub(super) fn layout(&mut self, doc: &Document, grid: Grid) -> Result<()> {
        self.paint = doc
            .query_selector("[data-paint]")?
            .and_then(|el| el.dyn_into().ok());
        self.grid = Some(grid);
        if let Some(paint) = &self.paint
            && !self.paint_active
        {
            paint.style().set_property("visibility", "hidden")?;
            paint.set_tab_index(-1);
        }
        Ok(())
    }

    fn place(&self, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        if let (Some(paint), Some(grid)) = (&self.paint, self.grid) {
            for (name, value) in [
                ("left", grid.left + f64::from(x) * grid.scale),
                ("top", grid.top + f64::from(y) * grid.scale),
                ("width", f64::from(w) * grid.scale),
                ("height", f64::from(h) * grid.scale),
            ] {
                paint.style().set_property(name, &format!("{value}px"))?;
            }
        }
        Ok(())
    }

    pub(super) fn focus_area(&mut self, view: View) -> Result<()> {
        let active = SCENES[view.index] == "workshop" && (0.12..=0.88).contains(&view.at);
        if self.paint_active != active
            && let Some(paint) = &self.paint
        {
            self.paint_active = active;
            paint
                .style()
                .set_property("visibility", if active { "visible" } else { "hidden" })?;
            paint.set_tab_index(if active { 0 } else { -1 });
        }
        Ok(())
    }
}

fn pressed(el: &Element, on: bool) -> Result<()> {
    el.set_attribute("aria-pressed", if on { "true" } else { "false" })
}

fn target(e: &Event) -> Option<Element> {
    e.target()?.dyn_into().ok()
}

fn each(
    root: &Element,
    selector: &str,
    mut visit: impl FnMut(Element) -> Result<()>,
) -> Result<()> {
    let list = root.query_selector_all(selector)?;
    for n in 0..list.length() {
        if let Some(node) = list.item(n) {
            visit(node.dyn_into()?)?;
        }
    }
    Ok(())
}

fn parse(attr: &str) -> Option<(usize, &str, i32)> {
    let (scene, rest) = attr.split_once(':')?;
    let i = SCENES.iter().position(|&s| s == scene)?;
    let (key, value) = rest
        .split_once('=')
        .map_or((rest, 1), |(k, v)| (k, v.parse().unwrap_or(1)));
    Some((i, key, value))
}

pub(super) fn install(host: &Rc<Host>) -> Result<()> {
    let root = host.doc.document_element().ok_or("root")?;
    for (attr, attribute) in [("data-tell", false), ("data-tell-class", true)] {
        each(&root, &format!("[{attr}]"), |element| {
            if let Some(value) = element.get_attribute(attr)
                && let Some((scene, key, _)) = parse(&value)
            {
                host.player
                    .borrow_mut()
                    .controls
                    .destinations
                    .push(Destination {
                        scene,
                        key: key.to_owned(),
                        element,
                        attribute,
                        value: None,
                    });
            }
            Ok(())
        })?;
    }
    each(&root, "[data-say]", |el| {
        let attr = el.get_attribute("data-say").ok_or("say")?;
        let Some((i, key, n)) = parse(&attr) else {
            return Ok(());
        };
        let key = key.to_owned();
        if key == "colour" {
            host.player
                .borrow_mut()
                .controls
                .colours
                .push((n, el.clone()));
        }
        if el.has_attribute("data-look") {
            for event in ["pointerenter", "pointerleave", "focus", "blur"] {
                host.listen(&el, event, move |p, _| {
                    let c = &mut p.controls;
                    match event {
                        "pointerenter" => c.hover = n,
                        "pointerleave" => c.hover = 0,
                        "focus" => c.focused = n,
                        _ => c.focused = 0,
                    }
                    c.say(i, "look", if c.hover != 0 { c.hover } else { c.focused });
                    Ok(())
                })?;
            }
        }
        let button = el.clone();
        let event = if el.is_instance_of::<HtmlInputElement>() {
            "input"
        } else {
            "click"
        };
        host.listen(&el, event, move |p, _| {
            let value = if let Some(input) = button.dyn_ref::<HtmlInputElement>() {
                let Ok(value) = input.value().parse() else {
                    return Ok(());
                };
                value
            } else if let Some(group) = button.closest("[data-one]")? {
                each(&group, "[data-say]", |peer| pressed(&peer, peer == button))?;
                n
            } else if let Some(old) = button.get_attribute("aria-pressed") {
                pressed(&button, old != "true")?;
                i32::from(old != "true")
            } else {
                n
            };
            p.controls.say(i, &key, value);
            Ok(())
        })
    })?;
    each(&root, "[data-sound],[data-pause]", |el| {
        let button = el.clone();
        host.listen(&el, "click", move |p, _| {
            let enable = button.get_attribute("aria-pressed").as_deref() != Some("true");
            let on = if button.has_attribute("data-sound") {
                p.audio.set_enabled(enable)
            } else {
                p.paused = enable;
                p.last = None;
                enable
            };
            pressed(&button, on)
        })
    })?;
    if let Some(area) = host.doc.query_selector("[data-paint]")? {
        let workshop = SCENES
            .iter()
            .position(|&s| s == "workshop")
            .ok_or("workshop")?;
        for event in ["focus", "blur"] {
            host.listen(&area, event, move |p, _| {
                p.controls
                    .say(workshop, "focus", i32::from(event == "focus"));
                Ok(())
            })?;
        }
        host.listen(&area, "keydown", move |p, e| {
            let e: KeyboardEvent = e.dyn_into()?;
            if !p.controls.paint_active || e.alt_key() || e.ctrl_key() || e.meta_key() {
                return Ok(());
            }
            let (key, n) = match e.key().as_str() {
                "ArrowLeft" => ("move", 0),
                "ArrowUp" => ("move", 1),
                "ArrowRight" => ("move", 2),
                "ArrowDown" => ("move", 3),
                " " | "Enter" => ("paint", 1),
                _ => return Ok(()),
            };
            e.prevent_default();
            p.controls.say(workshop, key, n);
            Ok(())
        })?;
    }
    for event in [
        "pointerdown",
        "pointermove",
        "pointerup",
        "pointercancel",
        "pointerout",
    ] {
        host.listen(&host.window,event,move |p,e|{
            let Some(el)=target(&e) else {return Ok(())};
            let e:PointerEvent=e.dyn_into()?;
            if !e.is_primary() {return Ok(());}
            let c=&mut p.controls;
            match event {
                "pointercancel"=>{c.release();return Ok(());}
                "pointerout"=>{if e.related_target().is_none(){c.release();}return Ok(());}
                "pointerup"=>{c.down=false;return Ok(());}
                "pointerdown" if e.button()!=0=>return Ok(()),
                _=>{}
            }
            if !c.down && !el.has_attribute("data-paint") &&
                el.closest("button,a,input,select,textarea,summary,label,h1,h2,h3,p,code,li,[contenteditable]")?.is_some() {
                c.pointer=None;
                return Ok(());
            }
            c.pointer=Some(p.canvas.grid.point(e.client_x(),e.client_y()));
            if event=="pointerdown" {c.down=true;c.tap=true;}
            Ok(())
        })?;
    }
    host.listen(&host.window, "blur", |p, _| {
        p.controls.release();
        Ok(())
    })
}
