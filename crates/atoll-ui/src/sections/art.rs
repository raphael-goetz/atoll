//! Original, self-contained gallery illustrations on a whole-pixel grid.

pub(super) enum Scene {
    Sunset,
    Lagoon,
    Lighthouse,
}

struct Pixels(String);

impl Pixels {
    fn new(width: i32, height: i32) -> Self {
        Self(format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {width} {height}' shape-rendering='crispEdges'>"
        ))
    }

    fn rect(&mut self, color: &str, x: i32, y: i32, width: i32, height: i32) {
        self.0.push_str(&format!(
            "<rect fill='#{color}' x='{x}' y='{y}' width='{width}' height='{height}'/>"
        ));
    }

    fn gradient(&mut self, y: i32, height: i32, [top, mid, bottom]: [&str; 3]) {
        self.0.push_str(&format!(
            "<linearGradient id='g{y}' x2='0' y2='1'><stop stop-color='#{top}'/>\
             <stop offset='0.6' stop-color='#{mid}'/><stop offset='1' stop-color='#{bottom}'/>\
             </linearGradient><rect y='{y}' width='160' height='{height}' fill='url(#g{y})'/>"
        ));
    }

    fn url(mut self) -> String {
        self.0.push_str("</svg>");
        let svg = self
            .0
            .replace('#', "%23")
            .replace('\'', "%27")
            .replace('<', "%3C")
            .replace('>', "%3E")
            .replace(' ', "%20");
        format!("data:image/svg+xml,{svg}")
    }

    fn palm(&mut self, x: i32, y: i32, lean: i32) {
        let shade = "081f2c";
        for (dx, dy) in [(0, 8), (1, 16), (3, 24), (6, 32)] {
            self.rect(shade, x + dx * lean, y - dy, 3, 8);
        }
        let (x, y) = (x + 6 * lean + 1, y - 32);
        for d in [-1, 1] {
            for (dx, dy, w, h) in [
                (5, -4, 8, 3),
                (10, -6, 6, 2),
                (5, 0, 11, 3),
                (13, 2, 6, 3),
                (16, 5, 3, 4),
                (5, 4, 4, 4),
                (7, 8, 3, 4),
            ] {
                self.rect(shade, x + d * dx - w / 2, y + dy, w, h);
            }
        }
        self.rect(shade, x - 4, y - 2, 9, 7);
        self.rect("15514a", x - 10, y - 1, 7, 1);
        self.rect("15514a", x + 3, y - 4, 6, 1);
    }
}

pub(super) fn landscape(scene: Scene) -> String {
    let mut p = Pixels::new(160, 90);
    let (sky, sea, mist, light, sun) = match scene {
        Scene::Sunset => (
            ["391b5b", "ed5980", "ffbb59"],
            ["d35f6e", "663665", "251f4b"],
            "974566",
            "ffe293",
            106,
        ),
        Scene::Lagoon => (
            ["167dc1", "5ed4e4", "ffe2a4"],
            ["5ce0bc", "078698", "083c60"],
            "41a6a7",
            "fff4c4",
            49,
        ),
        Scene::Lighthouse => (
            ["0a183a", "205294", "e49492"],
            ["4772a7", "163967", "081530"],
            "3c487b",
            "a9daf9",
            43,
        ),
    };
    p.gradient(0, 56, sky);
    p.gradient(56, 34, sea);
    if matches!(scene, Scene::Lighthouse) {
        for i in 0..28 {
            p.rect(light, (i * 43 + 15) % 160, (i * i * 7 + 4) % 36, 1, 1);
        }
        for (x, y, w, h) in [
            (0, 12, 3, 9),
            (2, 10, 2, 4),
            (2, 18, 4, 5),
            (5, 21, 5, 3),
            (9, 20, 3, 2),
        ] {
            p.rect("fff5cb", sun + x, y, w, h);
        }
    } else {
        let y = if matches!(scene, Scene::Sunset) {
            43
        } else {
            23
        };
        for (w, h) in [(5, 9), (7, 7), (9, 5)] {
            p.rect(light, sun - w, y - h, w * 2, h * 2);
        }
        for (x, y, w) in [(2, 29, 34), (46, 34, 24), (81, 19, 30), (124, 26, 43)] {
            p.rect(light, x, y, w, 1);
            p.rect(light, x + 5, y - 2, w / 2, 2);
            p.rect(light, x + 9, y - 4, w / 4, 2);
        }
    }
    // Break the horizon with stepped headlands and a trail of reflected light.
    for (x, h) in [
        15, 17, 14, 11, 12, 7, 5, 8, 9, 6, 5, 3, 1, 2, 5, 8, 7, 10, 15, 14,
    ]
    .into_iter()
    .enumerate()
    {
        p.rect(mist, x as i32 * 8, 56 - h, 8, h);
    }
    for i in 0..32 {
        p.rect(sea[0], (i * 59) % 160, 57 + (i * 13) % 31, 2 + i % 8, 1);
    }
    for i in 0..11 {
        p.rect(light, sun - 8 + (i * 7) % 9, 56 + i * 2, 14 - i, 1);
    }
    match scene {
        Scene::Sunset => {
            p.rect("261f40", 59, 62, 18, 2);
            p.rect("261f40", 62, 64, 12, 2);
            p.rect("261f40", 68, 42, 1, 21);
            for i in 0..6 {
                p.rect("fff2cb", 66 - i, 43 + i * 3, i + 2, 3);
                p.rect("ffac73", 70, 49 + i * 2, i + 1, 2);
            }
            p.palm(135, 81, -1);
        }
        Scene::Lagoon => {
            for (x, y) in [(76, 48), (86, 39), (101, 28), (116, 22), (138, 13)] {
                p.rect("105065", x, y, 160 - x, 62 - y);
                p.rect("116251", x - 3, y - 3, 27, 8);
                p.rect("31984d", x, y - 6, 24, 6);
                p.rect("88c755", x + 3, y - 7, 16, 2);
            }
            p.rect("46cde2", 106, 26, 11, 37);
            for (x, y) in [(106, 26), (110, 31), (113, 26)] {
                p.rect("bcfcf4", x, y, 2, 62 - y);
            }
            p.rect("bcfcf4", 102, 61, 20, 3);
            p.rect("bcfcf4", 97, 64, 32, 1);
        }
        Scene::Lighthouse => {
            for (x, y) in [(73, 60), (81, 55), (91, 48), (123, 53), (137, 58)] {
                p.rect("102842", x, y, 34, 64 - y);
                p.rect("18706a", x, y, 34, 2);
            }
            p.rect("fedcaa", 102, 22, 10, 26);
            p.rect("af4960", 102, 29, 10, 6);
            p.rect("af4960", 102, 40, 10, 5);
            p.rect("293653", 99, 21, 16, 3);
            p.rect("ffaf4f", 102, 14, 10, 7);
            p.rect("fff8ae", 104, 15, 6, 5);
            p.rect("18243d", 100, 12, 14, 2);
            p.rect("18243d", 104, 10, 6, 2);
            for x in [89, 117, 127] {
                p.rect("151f3c", x, 46, 8, 7);
                p.rect("ffbf64", x + 2, 48, 3, 3);
            }
        }
    }
    for (x, y, w) in [
        (0, 72, 32),
        (0, 76, 48),
        (0, 83, 61),
        (119, 81, 41),
        (142, 74, 18),
    ] {
        p.rect("081f2c", x, y, w, 90 - y);
        p.rect("14524c", x, y, w, 2);
    }
    p.palm(17, 74, 1);
    p.url()
}

pub(super) fn avatar(index: usize) -> String {
    let mut p = Pixels::new(16, 16);
    let animal = index % 3;
    let (background, coat, shade) = match animal {
        0 => ("fcce75", "eb713a", "a23836"),
        1 => ("9eeade", "5ebd6b", "237960"),
        _ => ("e4bbff", "9761c3", "543989"),
    };
    p.rect(background, 0, 0, 16, 16);
    p.rect(shade, 3, 10, 10, 6);
    p.rect(coat, 2, 5, 12, 8);
    p.rect(coat, 1, 7, 14, 4);
    for x in [2, 10] {
        p.rect(coat, x, 3, 4, 3);
        if animal == 1 {
            p.rect("fff6cb", x, 4, 4, 4);
            p.rect("13263e", x + 1, 5, 2, 2);
        } else {
            p.rect(shade, x + 1, 2, 2, 3);
            p.rect("fff6cb", x, 7, 4, 5);
            p.rect("13263e", x + 1, 7, 2, 3);
        }
    }
    match animal {
        0 => {
            p.rect("fff6cb", 5, 10, 6, 4);
            p.rect("13263e", 6, 10, 4, 2);
        }
        1 => {
            p.rect(shade, 4, 9, 8, 1);
            p.rect("fff6cb", 5, 12, 6, 4);
        }
        _ => {
            p.rect("ffb747", 6, 9, 4, 2);
            p.rect("ffb747", 7, 11, 2, 1);
        }
    }
    p.url()
}
