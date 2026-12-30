//! Native contact sheets. The full-size sheets are 750×330 for isolated
//! poses and 800×432 for light and dark panels. Small previews reduce each
//! cell uniformly, never resampling the actual transparent figure.

use super::*;

struct Cell {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    scale: i32,
}

impl Cell {
    fn new((w, h): (i32, i32), i: usize, mounted: bool) -> Self {
        let (cols, rows) = if w < h { (3, 5) } else { (5, 3) };
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let (left, top) = (col * w / cols, row * h / rows);
        let width = (col + 1) * w / cols - left;
        let height = (row + 1) * h / rows - top;
        let (cw, ch) = if mounted { (160, 144) } else { (150, 110) };
        let scale = (100 * width / cw).min(100 * height / ch).clamp(1, 100);
        Self {
            left,
            top,
            width,
            height,
            scale,
        }
    }

    fn px(&self, n: i32) -> i32 {
        (n * self.scale + 50) / 100
    }

    fn origin(&self, pic: &Frame, name: &str, mounted: bool) -> (i32, i32) {
        let x = self.left + (self.width - self.px(pic.w())) / 2;
        let bottom = self.top + self.height;
        let y = if !mounted {
            bottom - self.px(pic.h())
        } else if name == "lantern" {
            self.top + self.px(5)
        } else {
            let seat = match name {
                "cat" => 40,
                "builder" | "friends" => 54,
                _ => pic.h(),
            };
            bottom - self.px(28) - self.px(seat)
        };
        (x, y)
    }

    fn panel(&self, f: &mut Frame, i: usize) {
        let (paper, rail, edge) = if i.is_multiple_of(2) {
            (WHITE_2, INDIGO_11, INDIGO_14)
        } else {
            (BLUE_1, INDIGO_4, INDIGO_12)
        };
        let pad = self.px(3).max(1);
        let x = self.left + pad;
        let y = self.top + pad;
        let w = self.width - 2 * pad;
        let lip = self.top + self.height - self.px(28);
        f.rect(x, y, w, self.height - 2 * pad, paper);
        f.rect(x, lip, w, self.px(28) - pad, rail);
        f.rect(x, lip, w, self.px(2).max(1), edge);
        if FIGURES[i] == "lantern" {
            f.rect(x, y, w, pad, rail);
        }
    }
}

impl Cast {
    pub(super) fn rehearse(&mut self, input: &Input<'_>) {
        let mounted = input.at >= 0.68;
        let time = if input.calm { 0. } else { input.time };
        for (i, (pic, name)) in self.pictures.iter_mut().zip(FIGURES).enumerate() {
            let cell = Cell::new(self.size, i, mounted);
            let (x, y) = cell.origin(pic, name, mounted);
            let pointer = input.pointer.map(|(a, b)| {
                (
                    a.saturating_sub(x).saturating_mul(100) / cell.scale,
                    b.saturating_sub(y).saturating_mul(100) / cell.scale,
                )
            });
            figure(pic, name, time, pointer, input.tap);
        }
    }

    pub(super) fn display(&self, f: &mut Frame, mounted: bool) {
        f.clear(if mounted { INDIGO_2 } else { INDIGO_7 });
        for (i, pic) in self.pictures.iter().enumerate() {
            let cell = Cell::new((f.w(), f.h()), i, mounted);
            if mounted {
                cell.panel(f, i);
            }
            let (x, y) = cell.origin(pic, FIGURES[i], mounted);
            for b in 0..cell.px(pic.h()) {
                for a in 0..cell.px(pic.w()) {
                    let color = pic.get((a * 100 + 50) / cell.scale, (b * 100 + 50) / cell.scale);
                    if color != 0 {
                        f.set(x + a, y + b, color);
                    }
                }
            }
        }
    }
}
