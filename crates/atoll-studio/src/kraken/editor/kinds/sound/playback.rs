//! Decode the pinned library revision locally. Only a press starts audio.
//! The player is keyed by hash. Leaving the entry also drops its context.

use atoll_ui::Button;
use dioxus::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioBuffer, AudioBufferSourceNode, AudioContext, AudioScheduledSourceNode,
    OfflineAudioContext,
    wasm_bindgen::{JsCast, JsValue, closure::Closure},
};

use crate::kraken::Cms;

async fn decode(bytes: Vec<u8>) -> Result<(AudioBuffer, Vec<f32>), JsValue> {
    let context =
        OfflineAudioContext::new_with_number_of_channels_and_length_and_sample_rate(2, 1, 44100.)?;
    let data = js_sys::Uint8Array::from(bytes.as_slice());
    let audio: AudioBuffer = JsFuture::from(context.decode_audio_data(&data.buffer())?)
        .await?
        .dyn_into()?;
    let bars = super::peaks(audio.length(), |start, samples| {
        audio.copy_from_channel_with_start_in_channel(samples, 0, start)
    })?;
    Ok((audio, bars))
}

struct Playing {
    context: AudioContext,
    source: AudioBufferSourceNode,
    ended: Closure<dyn FnMut()>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        AudioScheduledSourceNode::set_onended(&self.source, None);
        let _ = self.context.close();
    }
}

fn play(
    buffer: &AudioBuffer,
    volume: f64,
    pitch: f64,
    mut active: Signal<bool>,
) -> Result<Playing, JsValue> {
    let context = AudioContext::new()?;
    let source = context.create_buffer_source()?;
    let ended = Closure::<dyn FnMut()>::new(move || active.set(false));
    let playing = Playing {
        context,
        source,
        ended,
    };
    playing.source.set_buffer(Some(buffer));
    playing
        .source
        .playback_rate()
        .set_value(pitch.clamp(0.01, 16.) as f32);
    let gain = playing.context.create_gain()?;
    gain.gain().set_value(volume.clamp(0., 1.) as f32);
    playing.source.connect_with_audio_node(&gain)?;
    gain.connect_with_audio_node(&playing.context.destination())?;
    AudioScheduledSourceNode::set_onended(
        &playing.source,
        Some(playing.ended.as_ref().unchecked_ref()),
    );
    playing.source.start()?;
    Ok(playing)
}

#[component]
pub(super) fn Player(hash: String, volume: f64, pitch: f64) -> Element {
    let cms = use_context::<Cms>();
    let mut loaded = use_resource(move || {
        let hash = hash.clone();
        async move {
            let bytes = (cms.session.client)().asset_bytes(&hash).await.ok()?;
            decode(bytes).await.ok()
        }
    });
    let mut active = use_signal(|| false);
    let mut current = use_signal(|| None::<Playing>);
    let mut failed = use_signal(|| false);
    use_effect(move || {
        if !active() {
            current.set(None)
        }
    });
    let Some(result) = loaded() else {
        return rsx! {p { class: "ui-loading", role:"status","Loading the recording…" }};
    };
    let Some((audio, bars)) = result else {
        return rsx! {
            p { role:"alert","Could not load this recording. Check file access and Ogg Vorbis support in your browser." }
            Button { label:"Try again",on_press:move |_|loaded.restart() }
        };
    };
    let seconds = format!("{:.2}", audio.duration());
    rsx! {
        svg { view_box:"0 0 288 80",width:"100%","aria-hidden":"true",
            for (i,peak) in bars.iter().enumerate(){
                rect { x:"{i*3}",y:"{39.-peak*38.}",width:"2",height:"{2.+peak*76.}",fill:"currentColor" }
            }
        }
        p { class:"ui-field-help","Original length · {seconds} seconds" }
        Button { label:if active(){"Stop"}else{"Play recording"},on_press:move |_|{
            failed.set(false);
            if active(){
                active.set(false);
                current.set(None);
            }else{
                match play(&audio,volume,pitch,active){
                    Ok(sound)=>{current.set(Some(sound));active.set(true);}
                    Err(_)=>failed.set(true),
                }
            }
        } }
        if failed(){ p { role:"alert","Could not start playback. Check your browser’s sound settings." } }
        if volume>1. || !(0.01..=16.).contains(&pitch) {
            p { class:"ui-field-help","Preview limits volume to 100% and pitch to 1–1,600%." }
        }
    }
}
