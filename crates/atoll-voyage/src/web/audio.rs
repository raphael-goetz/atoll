//! Click-to-start audio. The Web Audio clock plays contiguous short buffers.
//! An independent animation callback fills them even when the art is still.

use std::{cell::RefCell, rc::Rc};

use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{AudioContext, GainNode, Performance, Window};

use crate::{
    SCENES, Sound,
    sound::{Player, RATE},
};

// A whole number of device frames at both 44.1 and 48 kHz. Check the
// budget between 3.33 ms *of audio*, and leave time for the JS copies.
const SLICE: usize = 147;
const FRAMES: usize = SLICE * 8;
const AHEAD: f64 = 0.078;

#[derive(Default)]
pub(super) struct Audio {
    scene: usize,
    enabled: bool,
    hidden: bool,
    stream: Option<Rc<RefCell<Stream>>>,
}

impl Audio {
    /// Only the click handler calls this. Merely scrolling or returning to
    /// the tab must never create a context.
    pub(super) fn set_enabled(&mut self, on: bool) -> bool {
        if on && self.stream.is_none() {
            self.stream = Stream::open(SCENES[self.scene]).ok();
        }
        self.enabled = on && self.stream.is_some();
        self.update();
        self.enabled
    }

    pub(super) fn set_visible(&mut self, visible: bool) {
        let hidden = !visible;
        if self.hidden != hidden {
            self.hidden = hidden;
            self.update();
        }
    }

    fn update(&mut self) {
        let Some(stream) = &self.stream else { return };
        let mut stream = stream.borrow_mut();
        if self.hidden {
            stream.suspend();
        } else if stream.switch(self.enabled).is_err() {
            stream.suspend();
            self.enabled = false;
        }
    }

    pub(super) fn scene(&mut self, name: &str) {
        if let Some(id) = SCENES.iter().position(|&s| s == name) {
            self.scene = id;
            if let Some(stream) = &self.stream {
                stream.borrow_mut().player.scene(name);
            }
        }
    }

    pub(super) fn play(&mut self, sound: Sound) {
        if self.enabled
            && !self.hidden
            && let Some(stream) = &self.stream
        {
            stream.borrow_mut().player.play(sound);
        }
    }
}

struct Stream {
    window: Window,
    clock: Performance,
    context: AudioContext,
    master: GainNode,
    player: Player,
    callback: Option<Closure<dyn FnMut()>>,
    request: Option<i32>,
    fade_end: Option<f64>,
    next: f64,
    filled: usize,
    left: [f32; FRAMES],
    right: [f32; FRAMES],
}

impl Stream {
    fn open(scene: &str) -> Result<Rc<RefCell<Self>>, JsValue> {
        let window = web_sys::window().ok_or(JsValue::NULL)?;
        let clock = window.performance().ok_or(JsValue::NULL)?;
        let context = AudioContext::new()?;
        let master = context.create_gain()?;
        master.gain().set_value(0.0);
        master.connect_with_audio_node(&context.destination())?;
        let stream = Rc::new(RefCell::new(Self {
            window,
            clock,
            context,
            master,
            player: Player::new(scene),
            callback: None,
            request: None,
            fade_end: None,
            next: 0.0,
            filled: 0,
            left: [0.0; FRAMES],
            right: [0.0; FRAMES],
        }));
        let weak = Rc::downgrade(&stream);
        stream.borrow_mut().callback = Some(Closure::new(move || {
            if let Some(stream) = weak.upgrade() {
                let mut stream = stream.borrow_mut();
                stream.request = None;
                if stream.fill().is_err() {
                    stream.suspend();
                }
            }
        }));
        Ok(stream)
    }

    fn schedule(&mut self) -> Result<(), JsValue> {
        if self.request.is_none()
            && let Some(callback) = &self.callback
        {
            self.request = Some(
                self.window
                    .request_animation_frame(callback.as_ref().unchecked_ref())?,
            );
        }
        Ok(())
    }

    fn switch(&mut self, on: bool) -> Result<(), JsValue> {
        if !on && self.request.is_none() {
            return Ok(());
        }
        let now = self.context.current_time();
        let gain = self.master.gain();
        // A suspended context can still report the last automated value.
        // Resume from silence, but keep rapid mid-ramp toggles continuous.
        let level = if self.request.is_none() {
            0.0
        } else {
            gain.value()
        };
        gain.cancel_scheduled_values(now)?;
        gain.set_value_at_time(level, now)?;
        if on {
            drop(self.context.resume()?);
            self.fade_end = None;
            gain.linear_ramp_to_value_at_time(1.0, now + 0.6)?;
        } else {
            gain.linear_ramp_to_value_at_time(0.0, now + 0.035)?;
            self.fade_end = Some(self.clock.now() + 40.0);
        }
        self.schedule()
    }

    fn suspend(&mut self) {
        if let Some(id) = self.request.take() {
            let _ = self.window.cancel_animation_frame(id);
        }
        let gain = self.master.gain();
        let _ = gain.cancel_scheduled_values(self.context.current_time());
        gain.set_value(0.0);
        let _ = self.context.suspend();
        self.fade_end = None;
    }

    fn fill(&mut self) -> Result<(), JsValue> {
        let start = self.clock.now();
        if self.fade_end.is_some_and(|end| start >= end) {
            self.suspend();
            return Ok(());
        }
        let now = self.context.current_time();
        // Limit work even when timer resolution is reduced for privacy.
        for _ in 0..24 {
            if self.next >= now + AHEAD || self.clock.now() - start >= 2.5 {
                break;
            }
            let slice = self.filled..self.filled + SLICE;
            self.player
                .render(&mut self.left[slice.clone()], &mut self.right[slice]);
            self.filled += SLICE;
            if self.filled == FRAMES {
                self.filled = 0;
                let clock = self.context.current_time();
                if self.next <= clock {
                    // Following an underrun the first sample may be in the
                    // middle of a note. Ease back in over one short slice.
                    self.next = clock + 0.012;
                    for i in 0..SLICE {
                        let gain = i as f32 / SLICE as f32;
                        self.left[i] *= gain;
                        self.right[i] *= gain;
                    }
                }
                let buffer = self.context.create_buffer(2, FRAMES as u32, RATE as f32)?;
                buffer.copy_to_channel(&self.left, 0)?;
                buffer.copy_to_channel(&self.right, 1)?;
                let source = self.context.create_buffer_source()?;
                source.set_buffer(Some(&buffer));
                source.connect_with_audio_node(&self.master)?;
                source.start_with_when(self.next)?;
                self.next += FRAMES as f64 / f64::from(RATE);
            }
        }
        self.schedule()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(id) = self.request.take() {
            let _ = self.window.cancel_animation_frame(id);
        }
        let _ = self.context.close();
    }
}
