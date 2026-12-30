//! Presentations, not callback frequency. A throttled renderer receives
//! animation callbacks at 60 Hz even when it paints only 30 pictures.
#[derive(Default)]
pub(super) struct Meter {
    start: Option<f64>,
    last: f64,
    count: u32,
    press: Option<f64>,
    latency: Option<f64>,
    rate: f64,
}

impl Meter {
    pub(super) fn press(&mut self, time: f64) {
        self.press = Some(time);
    }

    pub(super) fn presented(&mut self, now: f64, name: &str) {
        if let Some(press) = self.press.take() {
            let latency = (now - press).max(0.);
            self.latency = Some(latency);
            web_sys::console::log_1(&format!("tide {name} first frame {latency:.1} ms").into());
        }
        if now - self.last > 250. {
            self.start = None;
            self.rate = 0.;
            self.count = 0;
        }
        self.last = now;
        let elapsed = now - *self.start.get_or_insert(now);
        if elapsed >= 900. {
            self.rate = 1000. * f64::from(self.count) / elapsed;
            web_sys::console::log_1(&format!("tide {name} {:.1} fps", self.rate).into());
            self.start = Some(now);
            self.count = 0;
        }
        self.count += 1;
    }

    pub(super) fn label(&self) -> String {
        match self.latency {
            Some(ms) => format!("{:.1} FPS  {ms:.1} MS KEY", self.rate),
            None => format!("{:.1} FPS", self.rate),
        }
    }
}
