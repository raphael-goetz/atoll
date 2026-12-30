//! "On this page" marks the section that is being read.

use super::navigation::active_section;
use crate::page::{Result, each};
use web_sys::{Document, Element};

pub(super) struct Outline {
    doc: Document,
    root: Element,
    /// Each link with the heading it leads to.
    links: Vec<(Element, Element)>,
    marked: Option<usize>,
}

impl Outline {
    pub(super) fn new(doc: &Document, root: &Element) -> Self {
        Self {
            doc: doc.clone(),
            root: root.clone(),
            links: Vec::new(),
            marked: None,
        }
    }

    /// Find the links of the page that is shown now.
    pub(super) fn read(&mut self) -> Result<()> {
        self.links.clear();
        let (doc, links) = (&self.doc, &mut self.links);
        each(&self.root, "nav[data-spy] a[href^='#']", |link| {
            if let Some(href) = link.get_attribute("href")
                && let Some(heading) = doc.get_element_by_id(&href[1..])
            {
                links.push((link, heading));
            }
            Ok(())
        })?;
        self.marked = self
            .links
            .iter()
            .position(|(link, _)| link.has_attribute("aria-current"));
        self.update();
        Ok(())
    }

    /// Move the mark if another section is being read.
    pub(super) fn update(&mut self) {
        let height = self.root.client_height();
        let bottom = self.root.scroll_height() - height;
        let active = active_section(
            self.links
                .iter()
                .map(|(_, heading)| heading.get_bounding_client_rect().top()),
            height,
            bottom > 0 && self.root.scroll_top() >= bottom - 1,
        );
        if active != self.marked {
            if let Some(i) = self.marked {
                let _ = self.links[i].0.remove_attribute("aria-current");
            }
            if let Some(i) = active {
                let _ = self.links[i].0.set_attribute("aria-current", "true");
            }
            self.marked = active;
        }
    }
}
