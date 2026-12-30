//! Attribute-based controls. Scene actions fan out to all matching views;
//! pointer coordinates and the workshop focus area belong to one local box.

use super::{
    Host, Player, Result,
    view::{Subject, View},
};
use crate::{Out, SCENES};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::{Element, Event, HtmlElement, HtmlInputElement, KeyboardEvent, PointerEvent};

struct Destination {
    scene: usize,
    key: String,
    element: Element,
    attribute: bool,
    value: Option<String>,
}

#[derive(Default)]
pub(super) struct Controls {
    pub debug: bool,
    pub trial: super::bots::Trial,
    pub rules: Vec<super::bots::Field>,
    destinations: Vec<Destination>,
    swatches: Vec<(String, i32, Element)>,
    buttons: Vec<(usize, Element)>,
    radios: Vec<(usize, HtmlInputElement)>,
    game: i32,
    map_status: Option<Element>,
    previous_item: Option<(i32, String)>,
    undo: bool,
    hover: i32,
    focused: i32,
}

impl Controls {
    pub(super) fn rule_change(&mut self, index: usize, key: &str, value: i32) {
        let switched = key == "game" && self.game != value;
        if switched {
            self.game = value;
        }
        let field = match self.game {
            0 => "target",
            1 => "rounds",
            _ => "runs",
        };
        if !switched && key != field {
            return;
        }
        // Scores arrive once a second. Never leave the previous template's
        // live score beside a newly selected rule for that whole interval.
        if let Some(label) = self.rules.iter().find_map(|r| r.caption(field)) {
            for dest in &mut self.destinations {
                if dest.scene == index && !dest.attribute {
                    let text = match dest.key.as_str() {
                        "state" => label.as_str(),
                        "score" if switched => "Starting match",
                        _ => continue,
                    };
                    dest.element.set_text_content(Some(text));
                    dest.value = Some(text.to_owned());
                }
            }
        }
    }

    // The painter announces a new drawing with "held". A stock picture
    // also has an item caption. Never leave a preset describing freehand ink.
    fn drawing(&mut self, index: usize, out: &Out) -> Result<()> {
        let undo = std::mem::take(&mut self.undo);
        let Some((key, _)) = out
            .messages
            .iter()
            .rev()
            .find(|(key, _)| matches!(*key, "held" | "item" | "preset"))
        else {
            return Ok(());
        };
        if *key != "held" {
            self.previous_item = None;
            return Ok(());
        }
        // Only restore an immediately preceding known preset. The painter
        // owns the actual undo history, including arbitrary pixel strokes.
        let restore = self.previous_item.take().filter(|_| undo);
        let selected = self.swatches.iter().find_map(|(field, n, button)| {
            (field == "item" && button.get_attribute("aria-pressed").as_deref() == Some("true"))
                .then_some(*n)
        });
        for dest in &mut self.destinations {
            if dest.scene == index && dest.key == "item" {
                if !undo
                    && let Some(n) = selected
                    && let Some(label) = dest.element.text_content()
                {
                    self.previous_item = Some((n, label));
                }
                dest.value = restore.as_ref().map(|(_, label)| label.clone());
                dest.element.set_text_content(dest.value.as_deref());
            }
        }
        for (field, n, button) in &self.swatches {
            if field == "item" {
                pressed(button, restore.as_ref().is_some_and(|(id, _)| n == id))?;
            }
        }
        Ok(())
    }

    pub(super) fn deliver(&mut self, view: &View, index: usize, out: &Out) -> Result<()> {
        for &(key, ref text) in &out.messages {
            if SCENES[index] == "arena" && key == "checks" {
                self.trial.update(text);
            }
            if SCENES[index] == "workshop" {
                if matches!(key, "colour" | "preset")
                    && let Ok(value) = text.parse::<i32>()
                {
                    let group = if key == "preset" { "item" } else { "colour" };
                    for (field, n, button) in &self.swatches {
                        if field == group {
                            pressed(button, *n == value)?;
                        }
                    }
                } else if key == "grid" {
                    place_grid(view, text)?;
                }
            }
            let start = if SCENES[index] == "arena"
                && key == "state"
                && self.game == 2
                && text.starts_with("0 of ")
            {
                self.rules.iter().find_map(|r| r.caption("runs"))
            } else {
                None
            };
            let text = start.as_ref().unwrap_or(text);
            for dest in &mut self.destinations {
                if dest.scene != index || dest.key != key || dest.value.as_ref() == Some(text) {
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
        if SCENES[index] == "workshop" {
            self.drawing(index, out)?;
        }
        Ok(())
    }
}

fn place_grid(view: &View, text: &str) -> Result<()> {
    let Some(el) = view.element.query_selector("[data-paint]")? else {
        return Ok(());
    };
    let paint: HtmlElement = el.dyn_into()?;
    let mut parts = text.split(',').filter_map(|s| s.parse::<f64>().ok());
    if let (Some(x), Some(y), Some(w), Some(h)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    {
        let grid = view.grid;
        for (name, value) in [
            ("left", grid.left + x * grid.scale),
            ("top", grid.top + y * grid.scale),
            ("width", w * grid.scale),
            ("height", h * grid.scale),
        ] {
            paint.style().set_property(name, &format!("{value}px"))?;
        }
    }
    Ok(())
}

fn pressed(el: &Element, on: bool) -> Result<()> {
    if let Some(input) = el.dyn_ref::<HtmlInputElement>()
        && input.type_() == "radio"
    {
        input.set_checked(on);
        return Ok(());
    }
    el.set_attribute("aria-pressed", if on { "true" } else { "false" })
}

pub(super) fn each(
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

pub(super) fn parse(attr: &str) -> Option<(usize, &str, i32)> {
    let (scene, rest) = attr.split_once(':')?;
    let i = SCENES.iter().position(|&s| s == scene)?;
    let (key, value) = match rest.split_once('=') {
        Some((k, v)) => (k, v.parse().ok()?),
        None => (rest, 1),
    };
    Some((i, key, value))
}

pub(super) fn install(host: &Rc<Host>) -> Result<()> {
    let root = host.doc.document_element().ok_or("root")?;
    host.player.borrow_mut().controls.debug = host
        .window
        .location()
        .search()?
        .trim_start_matches('?')
        .split('&')
        .any(|p| p == "tide=1");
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
    host.player.borrow_mut().controls.map_status = root.query_selector("[data-map-status]")?;
    host.player.borrow_mut().controls.trial = super::bots::Trial::install(&root)?;
    each(&root, "[data-say]", |el| say(host, el))?;
    each(&root, "[data-sound],[data-pause]", |el| {
        let button = el.clone();
        host.listen(&el, "click", move |p, _| {
            let enable = button.get_attribute("aria-pressed").as_deref() != Some("true");
            let on = if button.has_attribute("data-sound") {
                p.audio.set_enabled(enable)
            } else {
                p.paused = enable;
                button.set_attribute(
                    "title",
                    if enable {
                        "Resume animation"
                    } else {
                        "Pause animation"
                    },
                )?;
                p.last = None;
                enable
            };
            pressed(&button, on)
        })
    })?;
    stage(host, &root)?;
    each(&root, "[data-paint]", |el| keyboard(host, &el))?;
    for (index, v) in host.player.borrow().views.iter().enumerate() {
        pointer(host, &v.element, index)?;
    }
    host.listen(&host.window, "blur", |p, _| {
        for v in &mut p.views {
            v.pointer = Default::default();
        }
        Ok(())
    })
}

fn say(host: &Rc<Host>, el: Element) -> Result<()> {
    let attr = el.get_attribute("data-say").ok_or("say")?;
    let Some((i, key, n)) = parse(&attr) else {
        return Ok(());
    };
    if SCENES[i] == "arena" && el.get_attribute("type").as_deref() == Some("number") {
        return super::bots::field(host, &el, i, key);
    }
    let key = key.to_owned();
    if SCENES[i] == "workshop" && matches!(key.as_str(), "item" | "colour") {
        host.player
            .borrow_mut()
            .controls
            .swatches
            .push((key.clone(), n, el.clone()));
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
                let value = if c.hover != 0 { c.hover } else { c.focused };
                p.say(i, "look", value);
                Ok(())
            })?;
        }
    }
    if SCENES[i] == "map" && key == "cut" {
        if let Some(track) = el.closest(".ui-slider")? {
            let track: HtmlElement = track.dyn_into()?;
            let reading = track
                .next_element_sibling()
                .filter(|node| node.matches(".ui-slider-reading").unwrap_or(false));
            let input: HtmlInputElement = el.clone().dyn_into()?;
            host.listen(&el, "input", move |_, _| {
                let value = input.value();
                let label = crate::scenes::map::cut_label(input.value_as_number() as i32);
                input.set_attribute("aria-valuenow", &value)?;
                input.set_attribute("aria-valuetext", label)?;
                track.style().set_property(
                    "--slider-high",
                    &(input.value_as_number() / 100.).to_string(),
                )?;
                if let Some(reading) = &reading {
                    reading.set_text_content(Some(label));
                }
                Ok(())
            })?;
        }
        host.listen(&el, "change", |p, _| {
            if let Some(status) = &p.controls.map_status {
                status.remove_attribute("aria-busy")?;
            }
            Ok(())
        })?;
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
        if SCENES[i] == "arena" && key == "update" {
            super::bots::validate(p, i)?;
            p.controls.trial.start();
        }
        if SCENES[i] == "workshop" && matches!(key.as_str(), "undo" | "item" | "clear" | "paint") {
            p.controls.undo = key == "undo";
        }
        if SCENES[i] == "map"
            && let Some(status) = &p.controls.map_status
        {
            let message = match key.as_str() {
                "cut" => {
                    // Show each step while dragging, announce the final slice once.
                    status.set_attribute("aria-busy", "true")?;
                    if value == 0 {
                        "Whole island visible.".to_owned()
                    } else {
                        format!("Cutaway at {value}%.")
                    }
                }
                "turn" => {
                    let direction = if value < 0 { "left" } else { "right" };
                    format!("Turned {}° {direction}.", value.unsigned_abs())
                }
                _ => String::new(),
            };
            status.set_text_content(Some(&message));
        }
        p.say(i, &key, value);
        Ok(())
    })
}

fn show(p: &mut Player, index: usize) -> Result<()> {
    for v in p.views.iter_mut().filter(|v| v.stage) {
        v.select(index);
        v.element.set_attribute("data-view", SCENES[index])?;
        if let Some(group) = v.element.closest("[data-stage-group]")? {
            group.set_attribute("data-now", SCENES[index])?;
        }
    }
    // CSS uses the checked radio to choose a still before the first frame,
    // after a failed draw and when a visitor switches to reduced motion.
    for (n, radio) in &p.controls.radios {
        radio.set_checked(*n == index);
    }
    for (n, el) in &p.controls.buttons {
        pressed(el, *n == index)?;
    }
    Ok(())
}

fn stage(host: &Rc<Host>, root: &Element) -> Result<()> {
    each(root, "[data-show]", |el| {
        let id = el.get_attribute("data-show").ok_or("show")?;
        let Some(i) = SCENES.iter().position(|&name| name == id) else {
            return Ok(());
        };
        host.player
            .borrow_mut()
            .controls
            .buttons
            .push((i, el.clone()));
        let stage = host.clone();
        host.listen(&el, "click", move |p, event| {
            if p.views
                .iter()
                .all(|v| !v.stage || v.subject == Subject::Scene(i))
            {
                return Ok(());
            }
            if p.controls.debug {
                for v in p
                    .views
                    .iter_mut()
                    .filter(|v| v.stage && v.subject != Subject::Scene(i))
                {
                    v.meter.press(event.time_stamp());
                }
            }
            show(p, i)?;
            // A cold press may arrive just after the browser granted its
            // idle period. Present the first tiles in the input turn, so
            // the caption and picture reach the very same paint.
            if !stage.doc.hidden() && p.views.iter().any(|v| v.stage && v.visible()) {
                p.frame(&stage, stage.clock.now());
            }
            Ok(())
        })
    })?;
    let mut checked = None;
    each(root, "[data-stage-group] input[name=picture]", |el| {
        let radio: HtmlInputElement = el.clone().dyn_into()?;
        let name = radio.value();
        if let Some(i) = SCENES.iter().position(|&s| s == name) {
            if radio.checked() {
                checked = Some(Subject::Scene(i));
            }
            host.player.borrow_mut().controls.radios.push((i, radio));
            host.listen(&el, "change", move |p, _| show(p, i))?;
        }
        Ok(())
    })?;
    let initial = host
        .player
        .borrow()
        .views
        .iter()
        .find(|v| v.stage)
        .map(|v| v.subject);
    if let Some(Subject::Scene(i)) = checked.or(initial) {
        show(&mut host.player.borrow_mut(), i)?;
    }
    Ok(())
}

fn modified(e: &KeyboardEvent) -> bool {
    e.alt_key() || e.ctrl_key() || e.meta_key() || e.is_composing()
}

fn keyboard(host: &Rc<Host>, area: &Element) -> Result<()> {
    let workshop = SCENES
        .iter()
        .position(|&s| s == "workshop")
        .ok_or("workshop")?;
    for event in ["focus", "blur"] {
        host.listen(area, event, move |p, _| {
            p.say(workshop, "focus", i32::from(event == "focus"));
            Ok(())
        })?;
    }
    host.listen(area, "keydown", move |p, e| {
        let e: KeyboardEvent = e.dyn_into()?;
        if modified(&e) {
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
        p.say(workshop, key, n);
        Ok(())
    })
}

fn pointer(host: &Rc<Host>, element: &HtmlElement, index: usize) -> Result<()> {
    if element.has_attribute("data-figure") {
        host.listen(element, "click", move |p, event| {
            // Assistive activation can send a click without a preceding
            // pointer sequence. Ordinary clicks already acted on contact.
            if event
                .dyn_ref::<web_sys::MouseEvent>()
                .is_none_or(|e| e.detail() == 0)
            {
                let v = &mut p.views[index];
                v.pointer.tap = true;
                v.dirty = true;
            }
            Ok(())
        })?;
    }
    for event in [
        "pointerdown",
        "pointermove",
        "pointerup",
        "pointercancel",
        "pointerleave",
    ] {
        host.listen(element, event, move |p, e: Event| {
            let e: PointerEvent = e.dyn_into()?;
            if !e.is_primary() {
                return Ok(());
            }
            let v = &mut p.views[index];
            match event {
                "pointercancel" => {
                    v.dirty |= v.pointer.down;
                    v.pointer = Default::default();
                    return Ok(());
                }
                "pointerleave" => {
                    if !v.pointer.down && !v.pointer.tap {
                        v.pointer.point = None;
                    }
                    return Ok(());
                }
                "pointerup" => {
                    if let Some((x, y)) = v.pointer.orbit.take() {
                        let dx = e.client_x().abs_diff(x);
                        if dx >= (3. * v.grid.scale) as u32
                            && dx > e.client_y().abs_diff(y)
                            && let Some(status) = &p.controls.map_status
                        {
                            status.set_text_content(Some("Island turned."));
                        }
                    }
                    if let Some((x, y)) = v.pointer.release.take() {
                        v.pointer.tap = e.client_x().abs_diff(x).max(e.client_y().abs_diff(y)) <= 8;
                    }
                    v.dirty = true;
                    v.pointer.down = false;
                    v.pointer.clear_after_tap = e.pointer_type() == "touch";
                    return Ok(());
                }
                "pointerdown" if e.button() != 0 => return Ok(()),
                _ => {}
            }
            const OTHER_CONTROLS: &str =
                "button:not([data-paint]),a,input,select,textarea,summary,label,[contenteditable]";
            if let Some(target) = e.target().and_then(|e| e.dyn_into::<Element>().ok())
                && target.closest(OTHER_CONTROLS)?.is_some()
            {
                return Ok(());
            }
            let rect = v.element.get_bounding_client_rect();
            let x = f64::from(e.client_x() - v.element.client_left()) - rect.left();
            let y = f64::from(e.client_y() - v.element.client_top()) - rect.top();
            // The very first tap may be what wins an unmeasured box a slot.
            // Convert it into scene pixels only after fitting that box.
            v.pointer.point = Some((x, y));
            v.dirty |= v.pointer.down;
            if event == "pointerdown" {
                v.dirty = true;
                v.pointer.clear_after_tap = false;
                // Drawing and orbiting need the initial contact. Elsewhere
                // wait for touch release so a vertical scroll isn't a tap.
                let on_grid = e
                    .target()
                    .and_then(|el| el.dyn_into::<Element>().ok())
                    .is_some_and(|el| el.has_attribute("data-paint"));
                let defer = e.pointer_type() == "touch" && !on_grid && v.subject.name() != "map";
                if !v.stage && v.subject.name() == "map" {
                    v.pointer.orbit = Some((e.client_x(), e.client_y()));
                }
                v.pointer.down = !defer;
                v.pointer.tap = !defer;
                v.pointer.release = defer.then_some((e.client_x(), e.client_y()));
                // The browser still owns vertical touch scrolling. Pointer
                // capture merely keeps a horizontal drag alive off the edge.
                let _ = v.element.set_pointer_capture(e.pointer_id());
            }
            Ok(())
        })?;
    }
    Ok(())
}
