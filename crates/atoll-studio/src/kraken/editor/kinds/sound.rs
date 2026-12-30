//! A recording and the alternatives the game can choose in its place.

#[cfg(target_arch = "wasm32")]
mod playback;

use super::{Kind, Page, no_check, no_name, world::names};
use crate::kraken::editor::{
    Fields,
    controls::{
        Amount, Group, MoreOptions, Rows, YesNo, at,
        picker::{Choosing, EntryPicker},
        problem,
    },
    fields::Form,
};
use atoll_ui::{Button, ButtonVariant, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.sound",
    page: |page| rsx! {Sound{page}},
    check: no_check,
    name: no_name,
    shown: &[
        "/subtitle",
        "/variants/*/source/kind",
        "/variants/*/source/asset",
        "/variants/*/source/sound",
        "/variants/*/source/attenuation_distance",
        "/variants/*/volume",
        "/variants/*/pitch",
    ],
    more: &[
        "/variants/*/weight",
        "/variants/*/source/stream",
        "/variants/*/source/preload",
    ],
    technical: &[],
};

/// Keep the decoded channel in the browser. A long recording can take
/// hundreds of megabytes if copied wholesale into the editor.
#[cfg(any(test, target_arch = "wasm32"))]
fn peaks<E>(
    length: u32,
    mut read: impl FnMut(u32, &mut [f32]) -> Result<(), E>,
) -> Result<Vec<f32>, E> {
    let width = length.div_ceil(96);
    let mut samples = vec![0.; width.min(16_384) as usize];
    let mut bars = Vec::with_capacity(96);
    let mut start = 0;
    while start < length {
        let end = start.saturating_add(width).min(length);
        let mut peak = 0_f32;
        while start < end {
            let count = samples.len().min((end - start) as usize);
            let part = &mut samples[..count];
            read(start, part)?;
            peak = part.iter().map(|n| n.abs()).fold(peak, f32::max);
            start += count as u32;
        }
        bars.push(peak.min(1.));
    }
    Ok(bars)
}

#[component]
fn Preview(variant: Value) -> Element {
    let Some(hash) = variant["source"]["asset"]["hash"].as_str() else {
        return rsx! { p { "Open the linked sound to hear its recordings." } };
    };
    #[cfg(target_arch = "wasm32")]
    {
        rsx! { playback::Player { key:"{hash}",hash:hash.to_owned(),volume:variant["volume"].as_f64().unwrap_or(1.),pitch:variant["pitch"].as_f64().unwrap_or(1.) } }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = hash;
        rsx! { Button { label:"Play recording",disabled:true,on_press:move |_|{} } }
    }
}

#[component]
pub(super) fn Mix(form: Form, path: String) -> Element {
    let placed = form.def.id() == "atoll.sound_emitter";
    rsx! {
        Amount { form:form.clone(),path:"{path}/volume",label:"Volume",unit:"%",usual:1.,scale:0.01,whole:false,
            range_error:if placed { "Choose more than 0% and at most 1,600%." } else { "Choose more than 0%." } }
        Amount { form,path:"{path}/pitch",label:"Pitch",unit:"%",usual:1.,scale:0.01,whole:false,hint:"100% plays at the original pitch and speed.",
            range_error:if placed { "Choose between 50% and 200%." } else { "Choose more than 0%." } }
    }
}

#[component]
fn Alternatives(form: Form, mut selected: Signal<usize>, index: usize) -> Element {
    let mut body = form.body;
    let mut linking = use_signal(|| false);
    let follow = use_callback(move |next: Option<usize>| {
        selected.set(next.unwrap_or_else(|| index.saturating_sub(1)));
    });
    let add = use_callback(move |source: Value| {
        let mut rows = body.peek().payload["variants"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        selected.set(rows.len());
        rows.push(json!({"source":source}));
        body.write().set("/variants", Value::Array(rows));
    });
    let row = {
        let form = form.clone();
        use_callback(move |i: usize| {
            let path = format!("/variants/{i}");
            let source = at(&form, &format!("{path}/source"));
            let label = source["asset"]["path"]
                .as_str()
                .map(crate::library::file_name)
                .unwrap_or("Linked sound");
            rsx! {
                Button { label:"Edit {label}",variant:ButtonVariant::Quiet,on_press:move |_|selected.set(i) }
                Amount { form:form.clone(),path:"{path}/weight",label:"How often it plays",usual:1.,
                    hint:"A recording with 2 plays twice as often as one with 1." }
                if source["kind"]=="file" {
                    YesNo { form:form.clone(),path:"{path}/source/stream",label:"Stream as it plays" }
                    YesNo { form:form.clone(),path:"{path}/source/preload",label:"Load in advance" }
                }
            }
        })
    };
    rsx! {
        Group { title:"Recordings the game can choose",
            Rows { form:form.clone(),path:"/variants",names:names(&at(&form,""),"/variants","Recording"),least:1,row,follow:(index,follow) }
            crate::library::AssetField { id:form.id("/variants/add"),label:"Add a recording",field:"/sound",inline_upload:true,value:Value::Null,
                on_select:move |asset:Value|add.call(json!({"kind":"file","asset":asset})) }
            Button { label:"Link another sound",on_press:move |_|linking.set(true) }
            if linking(){
                Choosing { form:form.clone(),id:form.id("/variants/link"),family:KIND.schema,selected:"",
                    on_close:move |_|linking.set(false),on_choose:move |sound:String|{
                        linking.set(false);
                        add.call(json!({"kind":"event","sound":sound}));
                    } }
            }
        }
    }
}

#[component]
fn Sound(page: Page) -> Element {
    let Page {
        form,
        payload,
        saved,
        writable,
        ..
    } = page;
    let mut body = form.body;
    let selected = use_signal(|| 0usize);
    let count = payload["variants"].as_array().map_or(0, Vec::len);
    let index = selected().min(count.saturating_sub(1));
    let variant = &payload["variants"][index];
    let path = format!("/variants/{index}");
    let source = format!("{path}/source");
    let asset = format!("{source}/asset");
    let subtitle = payload["subtitle"].as_str().unwrap_or_default();
    rsx! {
        aside { class:"ce-preview-column k-stack",aria_label:"Sound preview",
            if count>1 { h3 { "Recording {index+1} of {count}" } }
            Preview { variant:variant.clone() }
            if !subtitle.is_empty() { p { "{subtitle}" } }
            if !saved.id.is_empty() {
                crate::kraken::explorer::Sources { id:saved.id.clone(),family:KIND.schema,heading:"Where it plays" }
            }
        }
        Fields { writable,
            if variant["source"]["kind"]=="event" {
                EntryPicker { form:form.clone(),path:"{source}/sound",family:KIND.schema,label:"Linked sound" }
            } else if count>0 {
                crate::library::AssetField { id:form.id(&asset),label:"Recording",field:"/sound",value:variant["source"]["asset"].clone(),
                    inline_upload:true,error:problem(&form,&asset),on_select:move |file|body.write().set(&asset,file) }
            }
            if count>0 { Mix { form:form.clone(),path:path.clone() } }
            if variant["source"]["kind"]=="file" {
                Amount { form:form.clone(),path:"{source}/attenuation_distance",label:"Heard up to",unit:"blocks",usual:16.,
                    hint:"The usual distance for a mono recording at normal volume." }
                if !variant["source"]["attenuation_distance"].is_null(){
                    Button { label:"Use the game’s distance",variant:ButtonVariant::Quiet,on_press:move |_|body.write().remove(&source,"attenuation_distance") }
                }
            }
            TextField { id:form.id("/subtitle"),label:"Subtitle",value:subtitle.to_owned(),error:problem(&form,"/subtitle"),
                hint:"Use a translation key from the pack. Leave blank for no subtitle.",
                on_edit:move |text:String|if text.is_empty(){body.write().remove("","subtitle")}else{body.write().set("/subtitle",json!(text))} }
            MoreOptions { form:form.clone(),paths:vec!["/variants".to_owned()],
                Alternatives { form,selected,index }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    fn waveform(samples: &[f32]) -> Vec<f32> {
        super::peaks(samples.len() as u32, |start, part| {
            let start = start as usize;
            part.copy_from_slice(&samples[start..start + part.len()]);
            Ok::<_, ()>(())
        })
        .unwrap()
    }

    #[test]
    fn waveform_keeps_peaks_on_either_side_of_silence() {
        assert_eq!(waveform(&[-0.75, 0., 0.5]), [0.75, 0., 0.5]);
        let mut samples = vec![0.; 192];
        samples[191] = -1.;
        let bars = waveform(&samples);
        assert_eq!(bars.len(), 96);
        assert_eq!(bars[95], 1.);
    }

    #[test]
    fn a_long_recording_keeps_peaks_across_reads_and_in_the_partial_tail() {
        let length = 96 * 20_000 - 1;
        let bars = super::peaks(length, |start, part| {
            assert!(part.len() <= 16_384);
            part.fill(0.);
            if start == 0 || start + part.len() as u32 == length {
                part[0] = -0.5;
            }
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(bars[0], 0.5);
        assert!(bars[1..95].iter().all(|bar| *bar == 0.));
        assert_eq!(bars[95], 0.5);
    }
}
