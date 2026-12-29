//! Only a requested bot trial belongs in the live region. Ordinary scores
//! continue to change visually while a visitor reads the rest of the page.

use super::{Result, controls::each};
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};

#[derive(Default)]
pub(super) struct Trial {
    status: Option<Element>,
    pending: bool,
}

impl Trial {
    pub(super) fn install(root: &Element) -> Result<Self> {
        each(root, "[data-tell='arena:score']", |score| {
            score.remove_attribute("aria-live")
        })?;
        let Some(checks) = root.query_selector("[data-tell-class='arena:checks']")? else {
            return Ok(Self::default());
        };
        let status = if let Some(status) = root.query_selector("[data-bot-status]")? {
            status
        } else {
            // Also support an older cached page with just the visual list.
            let doc = checks.owner_document().ok_or("document")?;
            let element: HtmlElement = doc.create_element("span")?.dyn_into()?;
            element.style().set_css_text(
                "position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)",
            );
            checks
                .parent_element()
                .ok_or("bot controls")?
                .append_child(&element)?;
            element.into()
        };
        status.set_attribute("role", "status")?;
        status.set_attribute("aria-live", "polite")?;
        status.set_attribute("aria-atomic", "true")?;
        checks.set_attribute("aria-hidden", "true")?;
        Ok(Self {
            status: Some(status),
            pending: false,
        })
    }

    pub(super) fn start(&mut self) {
        self.pending = true;
        self.announce("Testing with bots.");
    }

    pub(super) fn update(&mut self, checks: &str) {
        match checks {
            "0" => {
                self.pending = false;
                self.announce("");
            }
            "3" if self.pending => {
                self.pending = false;
                self.announce("Round complete. Ready for players.");
            }
            _ => {}
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.pending
    }

    fn announce(&self, message: &str) {
        if let Some(status) = &self.status {
            status.set_text_content(Some(message));
        }
    }
}

/// Track the last rule accepted by the match, separately from its editable
/// string. A change followed by blur must not immediately erase a correction.
pub(super) struct Field {
    input: web_sys::HtmlInputElement,
    note: Element,
    key: String,
    min: i32,
    max: i32,
    active: i32,
    steps: Vec<(bool, Element)>,
}

impl Field {
    fn new(input: web_sys::HtmlInputElement, key: &str) -> Result<Self> {
        let doc = input.owner_document().ok_or("document")?;
        let note = doc.create_element("span")?;
        let id = format!("rule-{key}-hint");
        note.set_id(&id);
        note.set_class_name("note");
        note.set_attribute("role", "status")?;
        note.set_attribute("hidden", "")?;
        input.set_attribute("aria-describedby", &id)?;
        let rule = input
            .closest(".rule")?
            .or_else(|| input.parent_element())
            .ok_or("rule")?;
        rule.append_child(&note)?;
        let min = input.min().parse().map_err(|_| "minimum")?;
        let max = input.max().parse().map_err(|_| "maximum")?;
        if min > max {
            return Err("invalid rule range".into());
        }
        let active = input.default_value().parse().map_err(|_| "rule value")?;
        let mut steps = Vec::new();
        if let Some(parent) = input.closest(".ui-number, .stepper")? {
            each(&parent, ":scope > button", |button| {
                steps.push((steps.is_empty(), button));
                Ok(())
            })?;
        }
        Ok(Self {
            input,
            note,
            key: key.to_owned(),
            min,
            max,
            active,
            steps,
        })
    }

    pub(super) fn caption(&self, key: &str) -> Option<String> {
        (self.key == key).then(|| super::rule::caption(key, self.active))
    }

    fn read(&mut self, commit: bool) -> Result<Option<i32>> {
        use super::rule::{Edit, edit};
        let number = self.input.value_as_number();
        let value = match edit(number, self.active, self.min, self.max, commit) {
            Edit::Draft => return Ok(None),
            Edit::Valid(value) => {
                if !commit {
                    self.note.set_attribute("hidden", "")?;
                    self.note.set_text_content(None);
                }
                value
            }
            Edit::Corrected(value) => {
                self.note.remove_attribute("hidden")?;
                self.note.set_text_content(Some(&format!(
                    "Use a whole number from {} to {}. Using {value}.",
                    self.min, self.max
                )));
                value
            }
        };
        if commit {
            self.input.set_value(&value.to_string());
        }
        self.input
            .set_attribute("aria-valuenow", &value.to_string())?;
        for (lower, button) in &self.steps {
            if value == if *lower { self.min } else { self.max } {
                button.set_attribute("disabled", "")?;
            } else {
                button.remove_attribute("disabled")?;
            }
        }
        let changed = self.active != value;
        self.active = value;
        Ok(changed.then_some(value))
    }
}

pub(super) fn field(
    host: &std::rc::Rc<super::Host>,
    el: &Element,
    scene: usize,
    key: &str,
) -> Result<()> {
    let mut field = Field::new(el.clone().dyn_into()?, key)?;
    let index = {
        let mut p = host.player.borrow_mut();
        if let Some(value) = field.read(true)? {
            p.say(scene, key, value);
        }
        p.controls.rules.push(field);
        p.controls.rules.len() - 1
    };
    for event in ["input", "change", "blur"] {
        host.listen(el, event, move |p, _| {
            apply(p, scene, index, event != "input")
        })?;
    }
    Ok(())
}

pub(super) fn validate(p: &mut super::Player, scene: usize) -> Result<()> {
    for index in 0..p.controls.rules.len() {
        apply(p, scene, index, true)?;
    }
    Ok(())
}

fn apply(p: &mut super::Player, scene: usize, index: usize, commit: bool) -> Result<()> {
    let rule = &mut p.controls.rules[index];
    if let Some(value) = rule.read(commit)? {
        let key = rule.key.clone();
        p.say(scene, &key, value);
    }
    Ok(())
}
