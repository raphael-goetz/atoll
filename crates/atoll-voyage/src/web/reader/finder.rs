//! The combobox keeps DOM focus while the active result changes.

use super::{
    navigation::next_option,
    reveal,
    search::{Hit, Index, Query, Section},
};
use crate::page::{Result, listen, status};
use js_sys::{Array, Promise, Reflect};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{
    Document, Element, Event, HtmlElement, HtmlInputElement, KeyboardEvent, Response, Window,
};

fn index(data: JsValue) -> Result<Index> {
    let rows: Array = data.dyn_into()?;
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
    // Only a completed list of real options owns a query. An error, help
    // link or partially rendered list must never activate on Enter.
    rendered: RefCell<Option<String>>,
    selected: Cell<Option<usize>>,
    dismissed: Cell<bool>,
}

impl Finder {
    // Both focus and click can start the same request. Retain the promise
    // callbacks with those listeners so a later focus can retry a failure.
    fn loader(self: &Rc<Self>, window: &Window) -> Result<impl Fn() + 'static> {
        let path = self.input.get_attribute("data-index").ok_or("index")?;
        let json = Closure::<dyn FnMut(JsValue) -> std::result::Result<Promise, JsError>>::new(
            |value: JsValue| {
                value
                    .dyn_into::<Response>()
                    .ok()
                    .filter(Response::ok)
                    .and_then(|response| response.json().ok())
                    .ok_or_else(|| JsError::new("index unavailable"))
            },
        );
        let ready = self.clone();
        let success = Closure::<dyn FnMut(JsValue)>::new(move |data| {
            ready.loaded(index(data).map_or(Load::Failed, Load::Ready));
        });
        let failed = self.clone();
        let failure = Closure::<dyn FnMut(JsValue)>::new(move |_| failed.loaded(Load::Failed));
        let window = window.clone();
        Ok(move || {
            let _ = window
                .fetch_with_str(&path)
                .then_map(&json)
                .then2(&success, &failure);
        })
    }

    fn loaded(&self, state: Load) {
        self.load.replace(state);
        // The visitor may have already typed, pressed Escape, or left.
        if !self.dismissed.get() {
            let _ = self.render();
        }
    }

    fn visibility(&self, open: bool, message: &str) -> Result<()> {
        let results = self.rendered.borrow().is_some();
        self.selected.set(None);
        self.input.remove_attribute("aria-activedescendant")?;
        self.input
            .set_attribute("aria-expanded", if results { "true" } else { "false" })?;
        self.list
            .set_attribute("role", if results { "listbox" } else { "region" })?;
        self.list.set_hidden(!open);
        if self.count.text_content().as_deref() != Some(message) {
            self.count.set_text_content(Some(message));
        }
        Ok(())
    }

    fn close(&self) -> Result<()> {
        self.dismissed.set(true);
        self.rendered.take();
        self.visibility(false, "")
    }

    fn option(&self, url: &str) -> Result<Element> {
        let link = self.doc.create_element("a")?;
        // A heading or old bookmark cannot contain a colon. Never activate
        // a chapter element that happens to be named like an option.
        link.set_id(&format!("reader:hit:{}", self.list.child_element_count()));
        link.set_class_name("found");
        link.set_attribute("href", url)?;
        link.set_attribute("role", "option")?;
        link.set_attribute("tabindex", "-1")?;
        link.set_attribute("aria-selected", "false")?;
        self.list.append_child(&link)?;
        Ok(link)
    }

    fn help(&self, message: &str) -> Result<()> {
        // The persistent status announces the message once. Keep the
        // visible copy and the ordinary Tab stop outside a listbox.
        let note = self.doc.create_element("div")?;
        note.set_class_name("found-text");
        note.set_attribute("aria-hidden", "true")?;
        note.set_text_content(Some(message));
        self.list.append_child(&note)?;
        let help = self.doc.create_element("a")?;
        help.set_class_name("found");
        help.set_attribute("href", "troubleshooting.html")?;
        help.set_text_content(Some("Troubleshooting"));
        self.list.append_child(&help)?;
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
        self.rendered.take();
        self.list.set_text_content(None);
        let input = self.input.value();
        let value = input.trim();
        let load = self.load.borrow();
        let index = match &*load {
            Load::Failed => {
                return self.help("Search couldn’t load. Focus the field again to retry.");
            }
            _ if value.is_empty() => return self.visibility(false, ""),
            Load::Ready(index) => index,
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
        self.rendered.replace(Some(input));
        self.list.set_scroll_top(0);
        let message = if count == 1 {
            "1 result".into()
        } else {
            format!("{count} results")
        };
        self.visibility(true, &message)
    }

    fn link(&self, n: usize) -> Option<Element> {
        self.doc.get_element_by_id(&format!("reader:hit:{n}"))
    }

    fn arrow(&self, down: bool) -> Result<()> {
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
            "Enter" | "ArrowDown" | "ArrowUp" => {
                let enter = name == "Enter";
                if enter {
                    // Also suppress implicit form submission on an empty list.
                    key.prevent_default();
                }
                if self.rendered.borrow().as_ref() != Some(&self.input.value()) {
                    return Ok(());
                }
                if !enter {
                    key.prevent_default();
                    return self.arrow(name == "ArrowDown");
                }
                if let Some(link) = self.link(self.selected.get().unwrap_or(0)) {
                    link.dyn_into::<HtmlElement>()?.click();
                }
                Ok(())
            }
            "Escape" => {
                key.prevent_default();
                self.close()
            }
            "Tab" if self.list.hidden() || self.rendered.borrow().is_some() => self.close(),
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
        list.set_id("reader:results");
    }
    list.set_attribute("aria-label", "Search results")?;
    input.set_attribute("role", "combobox")?;
    input.set_attribute("aria-controls", &list.id())?;
    input.set_attribute("aria-autocomplete", "list")?;
    input.set_attribute("aria-keyshortcuts", "/")?;
    let finder = Rc::new(Finder {
        doc: doc.clone(),
        input: input.clone().dyn_into()?,
        list: list.clone(),
        count: status(doc)?,
        load: RefCell::new(Load::Idle),
        rendered: RefCell::new(None),
        selected: Cell::new(None),
        dismissed: Cell::new(true),
    });
    finder.close()?;
    let fetch = Rc::new(finder.loader(window)?);
    for event in ["focus", "click"] {
        let (search, fetch) = (finder.clone(), fetch.clone());
        listen(&input, event, move || {
            // Clicking a field that still has focus after Escape should
            // reopen its results. Some activations send only a click.
            if event == "click" {
                search.input.focus()?;
            }
            let failed = matches!(*search.load.borrow(), Load::Failed);
            if super::navigation::activate_search(search.dismissed.get(), event, failed) {
                search.dismissed.set(false);
                if matches!(*search.load.borrow(), Load::Idle | Load::Failed) {
                    search.load.replace(Load::Loading);
                    fetch();
                }
                search.render()?;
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
    let field = input.clone();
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
    // The field was there before this program. Take over what is typed.
    if doc.active_element().is_some_and(|focus| focus == field) {
        field.dispatch_event(&Event::new("focus")?)?;
    }
    Ok(())
}
