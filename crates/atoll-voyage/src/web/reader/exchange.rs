//! Go from one docs page to another without loading the document anew.
//!
//! Only the content changes. The header, the search field and the list of all
//! pages stay as they are. Whatever cannot be exchanged is loaded as always.

use super::{
    chapter::{self, Chapter},
    middle,
    navigation::{self, Press},
    outline::Outline,
};
use crate::page::{Result, closest, each, on};
use js_sys::{Date, Function, Promise, Reflect};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{
    Document, Element, Event, FocusOptions, History, HtmlAnchorElement, HtmlElement, MouseEvent,
    PointerEvent, Response, ScrollBehavior, ScrollIntoViewOptions, ScrollRestoration,
    ScrollToOptions, Window,
};

/// So many pages stay in memory. The longest has 60 KB.
const PAGES: usize = 8;
/// A press takes a page from memory for five minutes.
const FRESH: f64 = 300_000.;
/// After three seconds the browser takes over and shows its own progress.
const PATIENCE: i32 = 3_000;
/// Crossing a link with the mouse is no sign of interest. Resting on it is.
const REST: i32 = 60;
/// The reading place is kept when scrolling has come to rest.
const SETTLED: i32 = 200;

/// The page somebody asked for.
struct Wish {
    page: usize,
    address: String,
    /// Back or forward. The address has changed already.
    step: bool,
    /// The reading place that belongs to this address.
    y: Option<f64>,
    /// Without a transition.
    still: bool,
}

struct Kept {
    page: usize,
    since: f64,
    text: Promise,
}

struct Guide {
    window: Window,
    doc: Document,
    root: Element,
    main: Element,
    history: History,
    /// Says the title of the new page when a link leads to one of its parts.
    status: Element,
    outline: Rc<RefCell<Outline>>,
    /// The name of every page and its entry in the list of all pages.
    pages: Vec<(String, Element)>,
    folder: String,
    /// The program and the style sheets of this document.
    files: Vec<String>,
    shown: Cell<usize>,
    /// Counts the wishes. Only the latest one changes the page.
    turn: Cell<u32>,
    /// The browser is loading a page. Leave everything to it.
    gone: Cell<bool>,
    kept: RefCell<Vec<Kept>>,
    text: Closure<dyn FnMut(JsValue) -> std::result::Result<Promise, JsError>>,
    ignore: Closure<dyn FnMut(JsValue)>,
}

impl Guide {
    fn address(&self) -> Result<String> {
        self.window.location().href()
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        self.pages.iter().map(|(name, _)| name.as_str())
    }

    fn page(&self, address: &str) -> Option<usize> {
        navigation::page(address, &self.folder, self.names())
    }

    fn next_turn(&self) -> u32 {
        self.turn.set(self.turn.get().wrapping_add(1));
        self.turn.get()
    }

    fn matches(&self, media: &str) -> bool {
        self.window
            .match_media(media)
            .is_ok_and(|query| query.is_some_and(|query| query.matches()))
    }

    fn scroll(&self, y: f64) {
        let place = ScrollToOptions::new();
        place.set_top(y);
        place.set_behavior(ScrollBehavior::Instant);
        self.window.scroll_to_with_scroll_to_options(&place);
    }

    /// Keep the reading place with the address, for back, forward and reload.
    fn save(&self) -> Result<()> {
        // The browser would scroll before the content has changed.
        self.history
            .set_scroll_restoration(ScrollRestoration::Manual)?;
        // Between a step and its page, the address belongs to another page.
        if self.page(&self.address()?) == Some(self.shown.get()) {
            let y = self.window.scroll_y()?.into();
            self.history.replace_state(&y, "")?;
        }
        Ok(())
    }

    /// Whoever returns gets a new document. There the browser itself can
    /// restore the reading place before anything is painted.
    fn leave(&self) -> Result<()> {
        self.next_turn();
        self.history.set_scroll_restoration(ScrollRestoration::Auto)
    }

    /// Get a page, or take it from memory.
    fn text(&self, page: usize, fresh: bool) -> Promise {
        let now = Date::now();
        let mut kept = self.kept.borrow_mut();
        if let Some(at) = kept.iter().position(|kept| kept.page == page) {
            let known = kept.remove(at);
            if !fresh || now - known.since < FRESH {
                let text = known.text.clone();
                kept.push(known);
                return text;
            }
        }
        if kept.len() == PAGES {
            kept.remove(0);
        }
        let address = format!("{}{}.html", self.folder, self.pages[page].0);
        let text = self.window.fetch_with_str(&address).then_map(&self.text);
        // Nobody has asked for this page yet, so nobody needs the error.
        let _ = text.catch(&self.ignore);
        kept.push(Kept {
            page,
            since: now,
            text: text.clone(),
        });
        text
    }

    /// Load the address the normal way.
    fn load(&self, address: &str) {
        self.next_turn();
        self.gone.set(true);
        let location = self.window.location();
        let here = self
            .address()
            .is_ok_and(|open| navigation::same_page(&open, address));
        let _ = if here {
            location.reload()
        } else {
            location.assign(address)
        };
    }

    fn press(self: &Rc<Self>, event: &Event) -> Result<()> {
        let Some(link) = closest(event, "a[href]")? else {
            return Ok(());
        };
        if self.gone.get() {
            return Ok(());
        }
        self.save()?;
        let mouse: &MouseEvent = event.unchecked_ref();
        let press = Press {
            button: mouse.button(),
            modified: mouse.ctrl_key() || mouse.meta_key() || mouse.shift_key() || mouse.alt_key(),
            handled: event.default_prevented(),
            apart: link.has_attribute("download") || link.has_attribute("target"),
        };
        let address = link.unchecked_into::<HtmlAnchorElement>().href();
        let open = self.address()?;
        if let Some(page) = navigation::follow(press, &open, &address, &self.folder, self.names()) {
            event.prevent_default();
            self.go(Wish {
                page,
                address,
                step: false,
                y: None,
                still: false,
            })?;
        }
        Ok(())
    }

    /// Back and forward, and every link to a heading of the open page.
    fn step(self: &Rc<Self>, still: bool) -> Result<()> {
        let address = self.address()?;
        let y = self.history.state()?.as_f64();
        let Some(page) = self.page(&address) else {
            return Ok(());
        };
        if page != self.shown.get() {
            return self.go(Wish {
                page,
                address,
                step: true,
                y,
                still,
            });
        }
        self.next_turn();
        // A new place on this page has nothing saved. The browser goes there.
        if let Some(y) = y {
            self.scroll(y);
        }
        Ok(())
    }

    fn go(self: &Rc<Self>, wish: Wish) -> Result<()> {
        let turn = self.next_turn();
        let text = self.text(wish.page, !wish.step);
        let wish = Rc::new(wish);
        let (guide, wanted) = (self.clone(), wish.clone());
        let arrived = Closure::once(move |text: JsValue| {
            if guide.turn.get() != turn {
                return;
            }
            let name = &guide.pages[wanted.page].0;
            match text
                .as_string()
                .and_then(|html| chapter::read(&html, name, &guide.files))
            {
                Some(chapter) => guide.show(turn, wanted, chapter),
                None => guide.load(&wanted.address),
            }
        });
        // An error, or no answer for too long.
        let guide = self.clone();
        let failed = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            if guide.turn.get() == turn {
                guide.load(&wish.address);
            }
        });
        let _ = text.then2(&arrived, &failed);
        self.window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                failed.as_ref().unchecked_ref(),
                PATIENCE,
            )?;
        arrived.into_js_value();
        failed.into_js_value();
        Ok(())
    }

    /// Exchange the content in a short transition where the browser has one.
    fn show(self: &Rc<Self>, turn: u32, wish: Rc<Wish>, chapter: Chapter) {
        let still = wish.still || self.matches("(prefers-reduced-motion: reduce)");
        let start = Reflect::get(&self.doc, &"startViewTransition".into())
            .ok()
            .and_then(|start| start.dyn_into::<Function>().ok());
        let fade = !still && start.is_none();
        let _ = self.root.toggle_attribute_with_force("data-fade", fade);
        let guide = self.clone();
        let change = Closure::once_into_js(move || {
            // The browser first takes a picture of the old page. Meanwhile
            // somebody can have asked for another one.
            if guide.turn.get() == turn && guide.exchange(&wish, &chapter).is_err() {
                guide.load(&wish.address);
            }
        });
        if !still
            && let Some(start) = start
            && let Ok(transition) = start.call1(&self.doc, &change)
        {
            // A transition that is cut short or left out rejects this one.
            if let Ok(ready) = Reflect::get(&transition, &"ready".into()) {
                let _ = ready.unchecked_into::<Promise>().catch(&self.ignore);
            }
        } else {
            let _ = change
                .unchecked_ref::<Function>()
                .call0(&JsValue::UNDEFINED);
        }
    }

    fn exchange(&self, wish: &Wish, chapter: &Chapter) -> Result<()> {
        let (address, id) = wish.address.split_once('#').unwrap_or((&wish.address, ""));
        if !wish.step {
            self.save()?;
            let top = 0.into();
            if self.address()? == address {
                self.history.replace_state(&top, "")?;
            } else {
                self.history.push_state_with_url(&top, "", Some(address))?;
            }
        }
        self.next_turn();
        self.facts(chapter)?;
        self.main.set_inner_html(&chapter.main);
        if let Some(outline) = self.doc.query_selector(".doc-toc")? {
            outline.remove();
        }
        self.main
            .insert_adjacent_html("afterend", &chapter.outline)?;

        let entry = &self.pages[wish.page].1;
        let old = self.shown.replace(wish.page);
        self.pages[old].1.remove_attribute("aria-current")?;
        entry.set_attribute("aria-current", "page")?;
        // On a phone the list is a menu that covers the content.
        match self.doc.query_selector(".doc-menu[open]")? {
            Some(menu) if self.matches("(width < 1024px)") => menu.remove_attribute("open")?,
            _ => middle(entry)?,
        }
        self.arrive(wish, id, chapter)?;
        self.outline.borrow_mut().read()
    }

    /// The title and what the page says about itself to others.
    fn facts(&self, chapter: &Chapter) -> Result<()> {
        self.doc.set_title(&chapter.title);
        let (title, description) = (Some(&chapter.title), Some(&chapter.description));
        let canonical = chapter.canonical.as_ref();
        for (tag, attribute, value) in [
            ("meta[name=description]", "content", description),
            ("meta[property='og:title']", "content", title),
            ("meta[property='og:description']", "content", description),
            ("link[rel=canonical]", "href", canonical),
            ("meta[property='og:url']", "content", canonical),
        ] {
            if let (Some(tag), Some(value)) = (self.doc.query_selector(tag)?, value) {
                tag.set_attribute(attribute, value)?;
            }
        }
        Ok(())
    }

    /// Move the keyboard focus and the view to the place that was asked for.
    fn arrive(&self, wish: &Wish, id: &str, chapter: &Chapter) -> Result<()> {
        let target = js_sys::decode_uri_component(id)
            .ok()
            .and_then(|id| self.doc.get_element_by_id(&String::from(id)));
        let heading = match &target {
            Some(target) => Some(target.clone()),
            None => self.main.query_selector("h1")?,
        };
        if let Some(heading) = heading {
            heading.set_attribute("tabindex", "-1")?;
            let focus = FocusOptions::new();
            focus.set_prevent_scroll(true);
            heading
                .unchecked_into::<HtmlElement>()
                .focus_with_options(&focus)?;
        }
        // The focus reads out the main heading. Elsewhere, name the page.
        let title = target.as_ref().map(|_| chapter.title.as_str());
        self.status.set_text_content(title);
        match (target, wish.y) {
            (Some(target), None) => {
                // Only the browser can mark the heading as the target.
                if !wish.step {
                    self.window.location().replace(&format!("#{id}"))?;
                }
                let place = ScrollIntoViewOptions::new();
                place.set_behavior(ScrollBehavior::Instant);
                target.scroll_into_view_with_scroll_into_view_options(&place);
            }
            (_, y) => self.scroll(y.unwrap_or(0.)),
        }
        Ok(())
    }
}

pub(super) fn install(
    window: &Window,
    doc: &Document,
    root: &Element,
    outline: Rc<RefCell<Outline>>,
) -> Result<()> {
    // The start page has another layout and no list of all pages.
    let (Some(main), Some(mark)) = (
        doc.query_selector("main")?,
        doc.query_selector(".chapters [aria-current=page]")?,
    ) else {
        return Ok(());
    };
    let mut pages: Vec<(String, Element)> = Vec::new();
    let mut shown = 0;
    each(root, ".chapters a", |entry| {
        let name = entry.get_attribute("href").unwrap_or_default();
        let name = name.trim_end_matches(".html");
        if entry == mark {
            shown = pages.len();
        }
        if name != "index" {
            pages.push((name.to_owned(), entry));
        }
        Ok(())
    })?;
    let mut files = Vec::new();
    for (tags, address) in [
        ("link[rel=stylesheet]", "href"),
        ("script[type=module]", "src"),
    ] {
        each(root, tags, |tag| {
            files.extend(tag.get_attribute(address));
            Ok(())
        })?;
    }
    let guide = Rc::new(Guide {
        window: window.clone(),
        doc: doc.clone(),
        root: root.clone(),
        main,
        history: window.history()?,
        status: crate::page::status(doc)?,
        outline,
        pages,
        folder: navigation::folder(&window.location().href()?).to_owned(),
        files,
        shown: Cell::new(shown),
        turn: Cell::new(0),
        gone: Cell::new(false),
        kept: RefCell::default(),
        text: Closure::new(|response: JsValue| {
            response
                .dyn_into::<Response>()
                .ok()
                .filter(Response::ok)
                .and_then(|response| response.text().ok())
                .ok_or_else(|| JsError::new("page unavailable"))
        }),
        ignore: Closure::new(|_: JsValue| {}),
    });

    let pressed = guide.clone();
    on(doc, &["click"], move |event| pressed.press(&event))?;
    let stepped = guide.clone();
    on(window, &["popstate"], move |event| {
        // On a phone, going back shows the old page while the finger moves.
        // A transition after that would be one too many.
        let shown = Reflect::get(&event, &"hasUAVisualTransition".into())?;
        stepped.step(shown.as_bool() != Some(false))
    })?;
    let left = guide.clone();
    on(window, &["beforeunload", "pagehide"], move |_| left.leave())?;
    let returned = guide.clone();
    on(window, &["pageshow"], move |_| {
        returned.gone.set(false);
        returned.save()
    })?;

    let settled = guide.clone();
    let settle = Closure::<dyn FnMut() -> Result<()>>::new(move || settled.save()).into_js_value();
    delayed(window, window, &["scroll"], settle, |_| Some(SETTLED))?;
    warm(&guide)?;

    // A reload keeps the reading place. The browser has gone there unless it
    // was told not to, or this program is faster.
    if guide.history.scroll_restoration()? == ScrollRestoration::Manual || window.scroll_y()? == 0.
    {
        guide.step(true)?;
    }
    guide.save()
}

/// Call back a while after the last of these events. `None` calls it off.
fn delayed(
    window: &Window,
    target: &web_sys::EventTarget,
    events: &[&str],
    callback: JsValue,
    mut delay: impl FnMut(&Event) -> Option<i32> + 'static,
) -> Result<()> {
    let window = window.clone();
    let mut timer = 0;
    on(target, events, move |event| {
        window.clear_timeout_with_handle(timer);
        if let Some(delay) = delay(&event) {
            timer = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                delay,
            )?;
        }
        Ok(())
    })
}

/// Get a page as soon as somebody is about to open it, unless the browser
/// saves data.
fn warm(guide: &Rc<Guide>) -> Result<()> {
    let saves = Reflect::get(&guide.window.navigator(), &"connection".into())
        .and_then(|connection| Reflect::get(&connection, &"saveData".into()))
        .is_ok_and(|saves| saves.is_truthy());
    if saves {
        return Ok(());
    }
    let near = Rc::new(Cell::new(0));
    let (warmed, page) = (guide.clone(), near.clone());
    let warm = Closure::<dyn FnMut()>::new(move || {
        let _ = warmed.text(page.get(), true);
    })
    .into_js_value();
    let guide = guide.clone();
    delayed(
        &guide.window.clone(),
        &guide.doc.clone(),
        &["pointerover", "pointerdown", "focusin"],
        warm,
        move |event| {
            let link = closest(event, "a[href]").ok()??;
            let address = link.unchecked_into::<HtmlAnchorElement>().href();
            let page = guide.page(&address)?;
            if page == guide.shown.get() {
                return None;
            }
            near.set(page);
            // A finger or a pressed button means it.
            let pointer = event.dyn_ref::<PointerEvent>();
            let sure = event.type_() == "pointerdown"
                || pointer.is_some_and(|pointer| pointer.pointer_type() != "mouse");
            Some(if sure { 0 } else { REST })
        },
    )
}
