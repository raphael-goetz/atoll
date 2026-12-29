//! The combobox keeps DOM focus while the active result changes.

use super::{
    navigation::next_option,
    reveal,
    search::{Hit, Index, Query, Section},
};
use crate::page::{Result, listen};
use js_sys::{Array, Reflect, futures::spawn_local};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{
    Document, Element, Event, HtmlElement, HtmlInputElement, KeyboardEvent, Response, Window,
};

async fn fetch(window: &Window, path: &str) -> Result<Index> {
    let response: Response = window.fetch_with_str(path).await?.dyn_into()?;
    if !response.ok() {
        return Err("index unavailable".into());
    }
    let rows: Array = response.json()?.await?.dyn_into()?;
    let mut sections = Vec::new();
    for row in rows.iter() {
        let field = |key: &str| -> Result<String> {
            Reflect::get(&row, &key.into())?
                .as_string()
                .ok_or_else(|| "invalid index".into())
        };
        sections.push(Section {
            url: field("u")?,
            title: field("t")?,
            heading: field("h")?,
            text: field("x")?,
        });
    }
    Ok(Index::new(sections))
}

enum Load {
    Idle,
    Loading,
    Ready(Index),
    Failed,
}

struct Finder {
    doc: Document,
    input: HtmlInputElement,
    list: HtmlElement,
    count: Element,
    load: RefCell<Load>,
    selected: Cell<Option<usize>>,
    dismissed: Cell<bool>,
}

impl Finder {
    fn focus(self: &Rc<Self>, window: &Window) -> Result<()> {
        self.dismissed.set(false);
        if matches!(*self.load.borrow(), Load::Idle | Load::Failed) {
            let path = self.input.get_attribute("data-index").ok_or("index")?;
            self.load.replace(Load::Loading);
            let (finder, window) = (self.clone(), window.clone());
            spawn_local(async move {
                let state = match fetch(&window, &path).await {
                    Ok(index) => Load::Ready(index),
                    Err(_) => Load::Failed,
                };
                finder.load.replace(state);
                // The visitor may have already typed, pressed Escape, or left.
                if !finder.dismissed.get() {
                    let _ = finder.render();
                }
            });
        }
        self.render()
    }

    fn visibility(&self, open: bool, message: &str) -> Result<()> {
        self.selected.set(None);
        self.input.remove_attribute("aria-activedescendant")?;
        self.input
            .set_attribute("aria-expanded", if open { "true" } else { "false" })?;
        self.list.set_hidden(!open);
        self.count.set_text_content(Some(message));
        Ok(())
    }

    fn close(&self) -> Result<()> {
        self.dismissed.set(true);
        self.visibility(false, "")
    }

    fn option(&self, url: &str) -> Result<Element> {
        let link = self.doc.create_element("a")?;
        link.set_id(&format!("reader-hit-{}", self.list.child_element_count()));
        link.set_class_name("found");
        link.set_attribute("href", url)?;
        link.set_attribute("role", "option")?;
        link.set_attribute("tabindex", "-1")?;
        link.set_attribute("aria-selected", "false")?;
        self.list.append_child(&link)?;
        Ok(link)
    }

    fn help(&self, message: &str) -> Result<()> {
        let link = self.option("troubleshooting.html")?;
        link.set_text_content(Some(message));
        let help = self.doc.create_element("span")?;
        help.set_class_name("found-text");
        help.set_text_content(Some("Troubleshooting"));
        link.append_child(&help)?;
        self.visibility(true, message)
    }

    fn marked(&self, parent: &Element, query: &Query, text: &str) -> Result<()> {
        let mut start = 0;
        for range in query.marks(text) {
            parent.append_with_str_1(&text[start..range.start])?;
            let mark = self.doc.create_element("mark")?;
            start = range.end;
            mark.set_text_content(Some(&text[range]));
            parent.append_child(&mark)?;
        }
        parent.append_with_str_1(&text[start..])
    }

    fn result(&self, hit: Hit<'_>, query: &Query) -> Result<()> {
        let section = hit.section;
        let link = self.option(&section.url)?;
        if hit.first_on_page {
            let page = self.doc.create_element("span")?;
            page.set_class_name("found-page");
            self.marked(&page, query, &section.title)?;
            link.append_child(&page)?;
        }
        link.set_attribute(
            "aria-label",
            &format!("{} · {}", section.title, section.heading),
        )?;
        let heading = self.doc.create_element("span")?;
        self.marked(&heading, query, &section.heading)?;
        link.append_child(&heading)?;
        let excerpt = self.doc.create_element("span")?;
        excerpt.set_class_name("found-text");
        excerpt.set_id(&format!("{}-text", link.id()));
        link.set_attribute("aria-describedby", &excerpt.id())?;
        if hit.before {
            excerpt.append_with_str_1("…")?;
        }
        self.marked(&excerpt, query, hit.excerpt)?;
        if hit.after {
            excerpt.append_with_str_1("…")?;
        }
        link.append_child(&excerpt)?;
        Ok(())
    }

    fn render(&self) -> Result<()> {
        self.list.set_text_content(None);
        let value = self.input.value();
        let value = value.trim();
        if value.is_empty() {
            return self.visibility(false, "");
        }
        let load = self.load.borrow();
        let index = match &*load {
            Load::Ready(index) => index,
            Load::Failed => {
                return self.help("Search couldn’t load. Focus the field again to retry.");
            }
            _ => return self.visibility(false, "Loading search…"),
        };
        let query = Query::new(value);
        let hits = index.find(&query);
        let count = hits.len();
        if count == 0 {
            let sample: String = value.chars().take(80).collect();
            return self.help(&format!("Nothing found for “{sample}”"));
        }
        for hit in hits {
            self.result(hit, &query)?;
        }
        self.list.set_scroll_top(0);
        let message = if count == 1 {
            "1 result".into()
        } else {
            format!("{count} results")
        };
        self.visibility(true, &message)
    }

    fn link(&self, n: usize) -> Option<Element> {
        self.doc.get_element_by_id(&format!("reader-hit-{n}"))
    }

    fn arrow(&self, down: bool) -> Result<()> {
        if self.list.hidden() {
            self.dismissed.set(false);
            self.render()?;
        }
        let count = self.list.child_element_count() as usize;
        let next = next_option(self.selected.get(), count, down);
        if let Some(old) = self.selected.replace(next).and_then(|n| self.link(n)) {
            old.set_attribute("aria-selected", "false")?;
        }
        if let Some(link) = next.and_then(|n| self.link(n)) {
            link.set_attribute("aria-selected", "true")?;
            self.input
                .set_attribute("aria-activedescendant", &link.id())?;
            reveal(&self.list, &link);
        }
        Ok(())
    }

    fn key(&self, key: KeyboardEvent) -> Result<()> {
        if key.default_prevented()
            || key.is_composing()
            || key.ctrl_key()
            || key.alt_key()
            || key.meta_key()
        {
            return Ok(());
        }
        let Some(target) = key.target().and_then(|v| v.dyn_into::<Element>().ok()) else {
            return Ok(());
        };
        let name = key.key();
        if name == "/"
            && target
                .closest("input,textarea,select,[contenteditable],[role=textbox],[role=combobox]")?
                .is_none()
        {
            key.prevent_default();
            return self.input.focus();
        }
        if !self.input.is_same_node(Some(&target)) {
            return Ok(());
        }
        match name.as_str() {
            "ArrowDown" | "ArrowUp" if !self.input.value().trim().is_empty() => {
                key.prevent_default();
                self.arrow(name == "ArrowDown")
            }
            "Enter" if !self.list.hidden() => {
                key.prevent_default();
                if let Some(link) = self.link(self.selected.get().unwrap_or(0)) {
                    link.dyn_into::<HtmlElement>()?.click();
                }
                Ok(())
            }
            "Escape" => {
                key.prevent_default();
                self.close()
            }
            "Tab" => self.close(),
            _ => Ok(()),
        }
    }
}

pub(super) fn install(window: &Window, doc: &Document) -> Result<()> {
    let Some(input) = doc.query_selector("input[type=search][data-find]")? else {
        return Ok(());
    };
    let list: HtmlElement = doc
        .query_selector("[data-found]")?
        .ok_or("results")?
        .dyn_into()?;
    if list.id().is_empty() {
        list.set_id("reader-results");
    }
    list.set_attribute("role", "listbox")?;
    list.set_attribute("aria-label", "Search results")?;
    input.set_attribute("role", "combobox")?;
    input.set_attribute("aria-controls", &list.id())?;
    input.set_attribute("aria-autocomplete", "list")?;
    input.set_attribute("aria-keyshortcuts", "/")?;
    let count = doc.create_element("span")?;
    count.set_class_name("ui-sr-only");
    count.set_attribute("role", "status")?;
    count.set_attribute("aria-live", "polite")?;
    doc.body().ok_or("body")?.append_child(&count)?;
    let finder = Rc::new(Finder {
        doc: doc.clone(),
        input: input.clone().dyn_into()?,
        list: list.clone(),
        count,
        load: RefCell::new(Load::Idle),
        selected: Cell::new(None),
        dismissed: Cell::new(true),
    });
    finder.close()?;
    for event in ["focus", "click"] {
        let (search, window) = (finder.clone(), window.clone());
        listen(&input, event, move || {
            // Clicking a field that still has focus after Escape should
            // reopen its results. Some activations send only a click.
            if event == "click" {
                search.input.focus()?;
            }
            if search.dismissed.get() {
                search.focus(&window)?;
            }
            Ok(())
        })?;
    }
    let edit = finder.clone();
    listen(&input, "input", move || {
        edit.dismissed.set(false);
        edit.render()
    })?;
    let clicked = finder.clone();
    listen(&list, "click", move || clicked.close())?;
    let keyboard = finder.clone();
    let keys = Closure::<dyn FnMut(KeyboardEvent) -> Result<()>>::new(move |key| keyboard.key(key));
    doc.add_event_listener_with_callback("keydown", keys.into_js_value().unchecked_ref())?;
    let outside = Closure::<dyn FnMut(Event) -> Result<()>>::new(move |e: Event| {
        if !finder.dismissed.get()
            && let Some(target) = e.target().and_then(|v| v.dyn_into::<Element>().ok())
            && !input.contains(Some(&target))
            && !list.contains(Some(&target))
        {
            finder.close()?;
        }
        Ok(())
    })
    .into_js_value();
    for event in ["pointerdown", "focusin"] {
        doc.add_event_listener_with_callback(event, outside.unchecked_ref())?;
    }
    Ok(())
}
