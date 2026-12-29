//! One immutable comparison page at a time, independent of camera updates.
use super::*;
use atoll_ui::{Choice, ControlSize, Select};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mark {
    pub dimension: String,
    pub position: [i32; 3],
    pub kind: usize,
}

const KINDS: [(&str, TagTone); 3] = [
    ("Added", TagTone::Green),
    ("Removed", TagTone::Red),
    ("Modified", TagTone::Amber),
];

#[derive(Deserialize, PartialEq)]
struct Changes {
    count: u64,
    positions: Vec<[i32; 3]>,
}

#[derive(Deserialize, PartialEq)]
struct Chunk {
    dimension: String,
    chunk: [i32; 2],
    channel: String,
    before: String,
    after: String,
    added: Changes,
    removed: Changes,
    modified: Changes,
    entities: bool,
    metadata: bool,
}

#[derive(Deserialize, PartialEq)]
struct PageDiff {
    base: Option<String>,
    target: String,
    metadata: bool,
    pack: bool,
    chunks: Vec<Chunk>,
    next: Option<Value>,
}

impl PageDiff {
    fn blocks(&self) -> ([u64; 3], Vec<Mark>) {
        let mut totals = [0; 3];
        let mut marks = Vec::new();
        for c in &self.chunks {
            for (kind, changes) in [&c.added, &c.removed, &c.modified].into_iter().enumerate() {
                totals[kind] += changes.count;
                marks.extend(changes.positions.iter().map(|position| Mark {
                    dimension: c.dimension.clone(),
                    position: *position,
                    kind,
                }));
            }
        }
        (totals, marks)
    }
}

#[component]
pub(super) fn ComparePanel(
    selection: Selection,
    branches: BTreeMap<String, String>,
    marks: Signal<Rc<Vec<Mark>>>,
    on_locate: EventHandler<(String, [i32; 3])>,
) -> Element {
    let session = use_context::<Session>();
    let mut against = use_signal(String::new);
    let mut page = use_signal(|| None::<Rc<PageDiff>>);
    let mut pending = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut index = use_signal(|| 0usize);
    let mut number = use_signal(|| 0usize);
    let mut options = vec![Choice::new("", "First parent")];
    options.extend(
        branches
            .iter()
            .filter(|(_, r)| **r != selection.revision)
            .map(|(b, _)| Choice::new(b, b)),
    );
    let read = use_callback(move |cursor: Option<Value>| {
        if *pending.peek() {
            return;
        }
        let branch = against();
        let base = branches
            .get(&branch)
            .map(|id| json!({"map":selection.map,"branch":branch,"revision":id}));
        let input = json!({"target":selection.input(),"base":base,"cursor":cursor});
        let target = selection.revision.clone();
        let next = if cursor.is_none() { 1 } else { number() + 1 };
        pending.set(true);
        message.set(String::new());
        spawn(async move {
            match (session.client)()
                .read::<PageDiff>("map.compare", &input)
                .await
            {
                Ok(data) if data.output.target == target => {
                    let result = Rc::new(data.output);
                    marks.set(Rc::new(result.blocks().1));
                    page.set(Some(result));
                    index.set(0);
                    number.set(next);
                }
                Ok(_) => message.set("This comparison belongs to another revision.".into()),
                Err(error) => {
                    message.set(failure(session, error));
                    page.set(None);
                    marks.set(Rc::default());
                }
            }
            pending.set(false);
        });
    });
    let jump = use_callback(move |i: usize| {
        if let Some(mark) = marks.read().get(i) {
            index.set(i);
            on_locate.call((mark.dimension.clone(), mark.position));
        }
    });
    rsx! {
        section { class:"ui-stack", aria_label:"Revision comparison",
            h4 { "Revision comparison" }
            if options.len()>1 {
                Select {id:"map-compare-base", label:"Compare with",value:against(), options,
                    disabled:pending(),
                    on_select:move |b| { against.set(b); page.set(None); marks.set(Rc::default()); } }
            }
            div {class:"ui-row",
                Button { label:if page.read().is_some() {"First page"} else {"Compare revisions"},
                    size:ControlSize::Small,loading:pending(),on_press:move |_|read.call(None) }
                if page.read().is_some() {
                    Button { label:"Hide comparison", size:ControlSize::Small,disabled:pending(),
                        on_press:move |_|{ page.set(None); marks.set(Rc::default()); } }
                }
            }
            if !message.read().is_empty() { p { role:"alert","{message}" } }
            if let Some(diff)=page() {
                if let Some(base)=&diff.base {
                    p { class:"ui-pane-meta", "Page {number}" }
                    atoll_ui::page::Details { label: "Compared versions",
                        atoll_ui::page::CopyField { label: "From version", value: base.clone(), compact: true }
                        atoll_ui::page::CopyField { label: "To version", value: diff.target.clone(), compact: true }
                    }
                    Summary {data:diff.clone(),on_locate}
                    if let Some(mark)=marks.read().get(index()) {
                        p { role:"status", "{KINDS[mark.kind].0} in {mark.dimension} · {mark.position:?}" }
                        div {class:"ui-row",
                            Button {label:"Go to change", size:ControlSize::Small, on_press:move |_|jump.call(index())}
                            Button {label:"Previous change",size:ControlSize::Small,disabled:index()==0,
                                on_press:move |_|jump.call(index().saturating_sub(1))}
                            Button {label:"Next change",size:ControlSize::Small,disabled:index()+1>=marks.read().len(),
                                on_press:move |_|jump.call(index()+1)}
                        }
                    }
                    if let Some(cursor)=diff.next.clone() {
                        Button {label:"Next page",size:ControlSize::Small,disabled:pending(),on_press:move |_|read.call(Some(cursor.clone()))}
                    }
                } else {
                    p { "This revision has no parent." }
                }
            }
        }
    }
}

#[component]
fn Summary(data: Rc<PageDiff>, on_locate: EventHandler<(String, [i32; 3])>) -> Element {
    let (counts, marks) = data.blocks();
    rsx! {
        div {class:"ui-row",role:"status",
            for (kind,(label,tone)) in KINDS.into_iter().enumerate() {
                Tag {label:"{label} {format_number(counts[kind])}",tone}
            }
        }
        p {class:"ui-pane-meta", "Block counts cover this page. Symbols show up to 32 blocks per category in each chunk." }
        if data.metadata { p { "Map or world metadata changed." } }
        if data.pack { p { "Pack or registry changed." } }
        if !marks.is_empty() { p {class:"ui-pane-meta","{format_number(marks.len())} navigation targets" } }
        if data.next.is_some() {
            p { if data.chunks.is_empty() { "No changed chunk on this page. " } "More chunks follow on the next page." }
        } else if data.chunks.is_empty() {
            p { "No changed chunk on this page." }
        }
        for item in data.chunks.iter().filter(|c|c.entities || c.metadata || c.before!=c.after ||
            matches!(c.before.as_str(),"unsupported"|"corrupt")) {
            div { class:"ui-stack",
                p { class:"ui-pane-meta", "{item.dimension} · {item.channel} chunk {item.chunk:?} · {item.before} → {item.after}" }
                if item.entities { p { "Entity records changed." } }
                if item.metadata { p { "Chunk metadata changed." } }
                if [item.before.as_str(),item.after.as_str()].iter().any(|s| matches!(*s,"unsupported"|"corrupt")) {
                    p { "This chunk could not be compared." }
                }
                Button {label:"Go to chunk {item.chunk:?}",size:ControlSize::Small,
                    on_press:{
                        let dimension=item.dimension.clone();
                        let [x,z]=item.chunk.map(|v|v.saturating_mul(16).saturating_add(8));
                        move |_|on_locate.call((dimension.clone(),[x,64,z]))
                    }}
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_mapview::camera::Camera;

    #[component]
    fn SummaryFixture(page: Rc<PageDiff>) -> Element {
        rsx! { Summary { data:page,on_locate:|_|{} } }
    }

    #[test]
    fn counts_targets_and_overlays_distinguish_all_change_kinds() {
        let page: PageDiff = serde_json::from_value(json!({
            "base":"older","target":"newer","metadata":true,"pack":true,
            "chunks":[{"dimension":"minecraft:overworld","chunk":[0,0],"channel":"terrain",
                "before":"present","after":"present","entities":true,"metadata":false,
                "added":{"count":48,"positions":[[0,0,0]]},
                "removed":{"count":1,"positions":[[1,0,0]]},
                "modified":{"count":1,"positions":[[2,0,0]]}}]
        }))
        .unwrap();
        let (totals, marks) = page.blocks();
        assert_eq!(totals, [48, 1, 1]);
        assert_eq!(marks[1].position, [1, 0, 0]);
        let summary = dioxus::ssr::render_element(rsx! {
            SummaryFixture { page: Rc::new(page) }
        });
        for text in [
            "Added 48",
            "Removed 1",
            "Modified 1",
            "Entity records changed",
            "Pack or registry changed",
            "Map or world metadata changed",
        ] {
            assert!(summary.contains(text), "{summary}");
        }
        assert!(!summary.contains("next page"), "{summary}");
        let page: PageDiff = serde_json::from_value(json!({
            "base":"older","target":"newer","metadata":false,"pack":false,
            "chunks":[],"next":{"region":0,"slot":256}
        }))
        .unwrap();
        let summary = dioxus::ssr::render_element(rsx! {
            SummaryFixture { page: Rc::new(page) }
        });
        assert!(
            summary.contains("No changed chunk on this page. "),
            "{summary}"
        );
        assert!(
            summary.contains("More chunks follow on the next page."),
            "{summary}"
        );
        let camera = Camera {
            target: [1.5, 0.5, 0.5],
            distance: 16.,
            ..Camera::default()
        };
        let draw = |dimension: &str| {
            dioxus::ssr::render_element(rsx! {
                markers::Overlay {metadata:Rc::new(json!({})),camera,aspect:1.5,dimension:dimension.to_owned(),changes:Rc::new(marks.clone())}
            })
        };
        let html = draw("minecraft:overworld");
        for ink in ["--success", "--danger", "--warning"] {
            assert!(html.contains(ink), "{html}");
            assert!(!draw("minecraft:the_end").contains(ink));
        }
    }
}
