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
