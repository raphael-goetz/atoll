//! A marker for each occupied time and a keyboard-accessible window of
//! moments. A large imported scene need not build thousands of buttons.

use atoll_ui::{Button, ButtonVariant, ControlSize};
use dioxus::prelude::*;
use serde_json::Value;
use std::collections::BTreeSet;

use super::{Cursor, Form, at, problem, rows, title};

fn seconds(cue: &Value) -> String {
    cue["tick"].as_u64().map_or_else(
        || "Choose a time".to_owned(),
        |tick| format!("{} s", tick as f64 / 20.),
    )
}

fn column(cue: &Value, duration: u64) -> Option<u64> {
    let tick = cue["tick"].as_u64()?;
    Some(2 + tick.min(duration).saturating_mul(196) / duration.max(1))
}

#[component]
fn Lane(track: Value, duration: u64, current: Option<usize>) -> Element {
    let cues = rows(&track["cues"]);
    let markers = cues
        .iter()
        .filter_map(|cue| column(cue, duration))
        .collect::<BTreeSet<_>>();
    let chosen = current
        .and_then(|i| cues.get(i))
        .and_then(|cue| column(cue, duration));
    rsx! {
        svg { view_box:"0 0 200 10",width:"100%","aria-hidden":"true",
            line { x1:"2",x2:"198",y1:"5",y2:"5",stroke:"currentColor",opacity:"0.35" }
            for at in markers { circle { cx:"{at}",cy:"5",r:"1.7",fill:"currentColor" } }
            if let Some(at)=chosen { circle { cx:"{at}",cy:"5",r:"3.5",stroke:"currentColor",fill:"none" } }
        }
    }
}

#[component]
pub(super) fn Timeline(
    form: Form,
    mut cursor: Cursor,
    t: usize,
    c: usize,
    duration: u64,
) -> Element {
    let tracks = at(&form, "/tracks");
    let track = &tracks[t];
    let cues = rows(&track["cues"]);
    let first = c.saturating_sub(2).min(cues.len().saturating_sub(5));
    let end = (first + 5).min(cues.len());
    let last = cues.len().saturating_sub(1);
    let time = duration as f64 / 20.;
    rsx! {
        aside { class:"ce-preview-column k-stack",aria_label:"Scene timeline",
            h3 { "Timeline · {time} seconds" }
            if track["kind"]=="text" {
                div { class:"ce-tooltip",
                    for span in rows(&track["cues"][c]["value"]) { {crate::kraken::review::rich(span)} }
                }
            }
            for (index,row) in rows(&tracks).iter().enumerate(){
                div { key:"{index}",class:"kr-stack",
                    Button { id:"ce-track-{index}",label:format!("{} · {}",index+1,title(row)),pressed:index==t,
                        variant:if index==t {ButtonVariant::Primary}else{ButtonVariant::Quiet},
                        on_press:move |_|cursor.set((index,0)) }
                    Lane { track:row.clone(),duration,current:(index==t).then_some(c) }
                    if problem(&form,&format!("/tracks/{index}")).is_some(){
                        p { class:"ui-field-help","Check this track." }
                    }
                    if index==t{
                        div { class:"ui-row",role:"group",aria_label:"Choose a moment",
                            if first>0{
                                Button { label:"First",size:ControlSize::Small,on_press:move |_|cursor.set((t,0)) }
                            }
                            for i in first..end{
                                Button { key:"{i}",id:"ce-moment-{t}-{i}",label:seconds(&cues[i]),size:ControlSize::Small,
                                    pressed:i==c,on_press:move |_|cursor.set((t,i)) }
                            }
                            if end<cues.len(){
                                Button { label:"Last",size:ControlSize::Small,on_press:move |_|cursor.set((t,last)) }
                            }
                        }
                    }
                }
            }
        }
    }
}
