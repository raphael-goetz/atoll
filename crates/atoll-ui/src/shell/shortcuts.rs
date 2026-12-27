//! Single-key commands are inactive during editing, composition and modal work.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shortcut {
    Prefix,
    Place(&'static str),
    Search,
    Primary,
    Help,
    Dismiss,
}

fn interpret(key: &str, prefix: &mut Option<f64>, now: f64) -> Option<Shortcut> {
    let second = prefix
        .take()
        .is_some_and(|start| (0.0..=1_500.0).contains(&(now - start)));
    Some(match key {
        "g" if second => Shortcut::Place("Games"),
        "h" if second => Shortcut::Place("Home"),
        "s" if second => Shortcut::Place("Servers"),
        "p" if second => Shortcut::Place("Players"),
        "c" if second => Shortcut::Place("Content"),
        "m" if second => Shortcut::Place("Maps"),
        "g" => {
            *prefix = Some(now);
            Shortcut::Prefix
        }
        "/" => Shortcut::Search,
        "?" => Shortcut::Help,
        "n" => Shortcut::Primary,
        "Escape" => Shortcut::Dismiss,
        _ => return None,
    })
}

#[cfg(target_arch = "wasm32")]
fn activate(doc: &web_sys::Document, selector: &str) -> bool {
    use wasm_bindgen::JsCast;
    let Ok(items) = doc.query_selector_all(selector) else {
        return false;
    };
    let mut visible = (0..items.length())
        .filter_map(|index| items.item(index)?.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|item| item.get_bounding_client_rect().width() > 0.0);
    // If a legacy screen has several primary actions, never guess which one.
    if let Some(item) = visible.next()
        && visible.next().is_none()
    {
        item.click();
        return true;
    }
    false
}

#[cfg(target_arch = "wasm32")]
pub(super) fn use_keys(
    mut palette: dioxus::prelude::Signal<bool>,
    links: Vec<super::Destination>,
    help: dioxus::prelude::EventHandler<()>,
) {
    use dioxus::prelude::*;
    use wasm_bindgen::{JsCast, closure::Closure};
    let navigation = try_consume_context::<super::ShellNavigation>();
    let follow = use_callback(move |name: &'static str| {
        if let Some(navigate) = navigation
            && let Some(place) = links.iter().find(|p| p.name == name)
        {
            navigate.0.call(place.href.clone());
        }
    });
    let listener = use_hook(|| {
        let doc = web_sys::window()?.document()?;
        let root = doc.clone();
        let mut prefix = None;
        let callback = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(
            move |event: web_sys::KeyboardEvent| {
                let key = event.key();
                if event.is_composing() || event.default_prevented() || event.repeat()
                || event.ctrl_key() || event.meta_key() || event.alt_key()
                || (event.shift_key() && key != "?")
                || root.query_selector("dialog:modal, .ui-popover, [role=menu]").ok().flatten().is_some()
                || event.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                    .and_then(|node| node.closest("input,textarea,select,[contenteditable]:not([contenteditable=false]),[role=textbox],[role=combobox]").ok().flatten()).is_some()
            {
                prefix = None;
                return;
            }
                let Some(shortcut) = interpret(&key, &mut prefix, event.time_stamp()) else {
                    return;
                };
                match shortcut {
                    Shortcut::Prefix => {}
                    Shortcut::Place(name) => follow.call(name),
                    Shortcut::Search => palette.set(true),
                    Shortcut::Help => help.call(()),
                    Shortcut::Primary => {
                        if !activate(
                            &root,
                            ".ui-studio main .ui-btn[data-variant=game]:not(:disabled,[aria-disabled=true],[aria-busy=true])",
                        ) {
                            return;
                        }
                    }
                    // A focused panel handles Escape itself. Also let someone
                    // working in the list close a docked panel beside it.
                    Shortcut::Dismiss => {
                        if !activate(&root, ".ui-studio .ui-side-panel[open] > header button") {
                            return;
                        }
                    }
                }
                event.prevent_default();
            },
        );
        doc.add_event_listener_with_callback("keydown", callback.as_ref().unchecked_ref())
            .ok()?;
        Some(std::rc::Rc::new((doc, callback)))
    });
    use_drop(move || {
        if let Some(listener) = listener {
            let _ = listener.0.remove_event_listener_with_callback(
                "keydown",
                listener.1.as_ref().unchecked_ref(),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_need_two_keys_and_an_expired_or_interrupted_prefix_is_discarded() {
        let mut prefix = None;
        for (key, name) in [
            ("h", "Home"),
            ("g", "Games"),
            ("s", "Servers"),
            ("p", "Players"),
            ("c", "Content"),
            ("m", "Maps"),
        ] {
            assert_eq!(interpret("g", &mut prefix, 1.0), Some(Shortcut::Prefix));
            assert_eq!(
                interpret(key, &mut prefix, 1_000.0),
                Some(Shortcut::Place(name))
            );
            assert_eq!(prefix, None);
        }
        interpret("g", &mut prefix, 1.0);
        assert!(interpret("p", &mut prefix, 2_000.0).is_none());
        interpret("g", &mut prefix, 1.0);
        assert_eq!(interpret("/", &mut prefix, 2.0), Some(Shortcut::Search));
        assert!(interpret("s", &mut prefix, 3.0).is_none());
        assert_eq!(interpret("?", &mut prefix, 4.0), Some(Shortcut::Help));
        assert_eq!(interpret("n", &mut prefix, 5.0), Some(Shortcut::Primary));
        assert_eq!(
            interpret("Escape", &mut prefix, 6.0),
            Some(Shortcut::Dismiss)
        );
    }
}
