//! Choose a block by clicking it on a map, for editors outside the map pages.

use super::{viewport::*, *};

/// Shows the newest version of a map, or the pinned one, and answers with the
/// block that somebody clicks.
#[component]
pub(crate) fn PickBlock(
    map: String,
    revision: Option<String>,
    dimension: Option<String>,
    on_pick: EventHandler<[i32; 3]>,
) -> Element {
    let session = use_context::<Session>();
    let mut page = use_resource(use_reactive!(|map, revision| async move {
        let client = (session.client)();
        let record = records(&client, true)
            .await?
            .into_iter()
            .find(|record| record.id == map)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "This map is gone."))?;
        let mut selection = record
            .primary()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "This map is empty."))?;
        if let Some(revision) = revision {
            selection.revision = revision;
        }
        let page = crate::map_picture::watch(
            session,
            &selection.map,
            &selection.revision,
            false,
            read_page(&client, &selection),
            |page| page.private(),
        )
        .await?;
        Ok::<_, ApiError>((selection, page))
    }));
    crate::map_picture::use_recheck(move || {
        if page.finished() {
            page.restart();
        }
    });
    if !allowed(session, "map.metadata") || !allowed(session, "tiles.status") {
        return rsx! { p { "You need access to maps to choose a block." } };
    }
    match page.read().as_ref() {
        None => rsx! { p { role:"status", "Opening the map…" } },
        Some(Ok((_, page))) if !page.can_show_textures(session) => rsx! {
            p { "You need access to map pictures to choose a block." }
        },
        Some(Ok((selection, page))) if page.report.is_some() => rsx! {
            for report in page.report.iter() {
                Scene { key:"{selection.map}/{selection.revision}/{report.report}",
                    selection:selection.clone(), page:page.clone(), dimension:dimension.clone(), on_pick }
            }
        },
        Some(Ok(_)) => rsx! {
            p { "There is no picture yet. For a large map, open Maps and choose Make a picture, or enter the three numbers here." }
        },
        Some(Err(_)) => rsx! {
            p { "The map could not be opened. You can still write the three numbers." }
            Button { label:"Try again", on_press:move |_| page.restart() }
        },
    }
}

#[component]
fn Scene(
    selection: Selection,
    page: Rc<Page>,
    dimension: Option<String>,
    on_pick: EventHandler<[i32; 3]>,
) -> Element {
    let names = dimensions(&page);
    let name = use_hook(|| {
        dimension
            .filter(|name| names.contains(name))
            .or_else(|| names.get("minecraft:overworld").cloned())
            .or_else(|| names.first().cloned())
            .unwrap_or_default()
    });
    let start = use_hook(|| fit_map(&page, &name, 1., None));
    let mut view = View {
        camera: use_signal(|| start),
        zoom: use_signal(|| None),
        dimension: use_signal(|| name.clone()),
        aspect: use_signal(|| 1.),
        pick: use_signal(|| None),
        block: use_signal(|| None),
        notice: use_signal(String::new),
        status: use_signal(String::new),
        progress: use_signal(|| [0; 4]),
        retry: use_signal(|| false),
        terrain: use_signal(|| true),
        night: use_signal(|| false),
        graphics_error: use_signal(|| None),
        blocks: use_signal(|| None),
    };
    // Frame the map again once its size is known, until somebody moves it.
    let mut fitted = use_signal(|| Some(start));
    use_effect(use_reactive((&page, &name), move |(page, name)| {
        let aspect = (view.aspect)();
        let blocks = (view.blocks)();
        let Some(previous) = *fitted.peek() else {
            return;
        };
        if *view.camera.peek() != previous {
            fitted.set(None);
            return;
        }
        let next = fit_map(&page, &name, aspect, blocks.as_ref());
        if previous != next {
            view.camera.set(next);
            fitted.set(Some(next));
        }
    }));
    use_effect(move || {
        if let Some(block) = (view.block)() {
            on_pick.call(block);
        }
    });
    let Some(report) = page.report.clone() else {
        return rsx! {};
    };
    let whole = page.clone();
    rsx! {
        div { class:"map-page map-pick",
            div { class:"map-scene",
                if view.graphics_error.read().is_some() {
                    p { role:"status", "The 3D view couldn’t load. You can still write the three numbers." }
                } else {
                    Canvas { selection, report, view,
                        on_fit:move |_| view.camera.set(fit_map(&whole,&(view.dimension)(),(view.aspect)(),(view.blocks)().as_ref())),
                    }
                }
            }
            p { id:"map-camera-help", class:"ui-field-help",
                "Drag to turn the map, scroll to come closer, then click the block it stands on. With the keyboard: arrow keys to move, Enter to choose." }
        }
    }
}
