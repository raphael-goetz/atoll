//! Original island sprites on a 96 × 72 grid. The sea stays transparent
//! so the dotted routes can pass behind the buildings.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Island {
    Lobby,
    Arena,
    Survival,
    Harbour,
}

impl Island {
    /// SVG content in local coordinates. The caller supplies the frame and title.
    pub(crate) fn drawing(self) -> String {
        let mut picture = Pixels::empty();
        picture.shore(self);
        match self {
            Self::Lobby => picture.lobby(),
            Self::Arena => picture.arena(),
            Self::Survival => picture.farm(),
            Self::Harbour => picture.harbour(),
        }
        picture.paths()
    }
}

// SVGs also travel on their own, without the page's CSS variables. Resolve the
// studio inks at export and add a few intermediate shades for wood and shadows.
fn paint(key: u8) -> &'static str {
    let token = match key {
        b'#' => "--art-depth",
        b'b' => "--art-basalt",
        b'r' => "--art-rock",
        b'v' => "--art-dusk",
        b'h' => "--art-haze",
        b'c' => "--art-cloud",
        b'w' => "--art-foam",
        b's' => "--art-sea",
        b'u' => "--art-water",
        b'a' => "--art-spray",
        b'p' => "--art-pine",
        b'g' => "--art-leaf",
        b'm' => "--art-mint",
        b'o' => "--art-glow",
        b't' => "--art-sand",
        b'y' => "--art-sun",
        b'R' => "--tag-red",
        b'B' => "--tag-blue",
        b'G' => "--tag-amber",
        b'q' => return "#2D3B6C", // depth and sea
        b'f' => return "#214054", // pine and basalt
        b'n' => return "#754560", // shaded timber
        b'x' => return "#B86454", // sunlit timber
        b'i' => return "#FF6E5F", // red and glow
        b'Y' => return "#FFF1C2", // lantern core
        _ => return "none",
    };
    include_str!("../../../design/tokens.css")
        .lines()
        .find_map(|line| {
            let (name, value) = line.trim().split_once(": ")?;
            (name == token).then_some(value.trim_end_matches(';'))
        })
        .unwrap_or("none")
}

const WIDTH: usize = 96;
const HEIGHT: usize = 72;

struct Pixels([[u8; WIDTH]; HEIGHT]);

impl Pixels {
    fn empty() -> Self {
        Self([[0; WIDTH]; HEIGHT])
    }

    fn block(&mut self, x: usize, y: usize, w: usize, h: usize, ink: u8) {
        for row in &mut self.0[y..y + h] {
            row[x..x + w].fill(ink);
        }
    }

    // A dot leaves the underlying layer visible.
    fn stamp(&mut self, x: usize, y: usize, sprite: &str) {
        for (dy, row) in sprite.trim().lines().enumerate() {
            for (dx, ink) in row.trim().bytes().enumerate() {
                if ink != b'.' {
                    self.0[y + dy][x + dx] = ink;
                }
            }
        }
    }

    // Combine runs into rectangles, then put all rectangles in a colour on
    // one path. Hidden pixels in overlapping stamps cost nothing in the SVG.
    fn paths(mut self) -> String {
        let mut paths = BTreeMap::<u8, String>::new();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let ink = self.0[y][x];
                if ink == 0 {
                    continue;
                }
                let w = self.0[y][x..].iter().take_while(|&&p| p == ink).count();
                let h = self.0[y..]
                    .iter()
                    .take_while(|row| row[x..x + w].iter().all(|&p| p == ink))
                    .count();
                self.block(x, y, w, h, 0);
                paths
                    .entry(ink)
                    .or_default()
                    .push_str(&format!("M{x} {y}h{w}v{h}H{x}z"));
            }
        }
        paths
            .into_iter()
            .map(|(key, path)| format!(r#"<path fill="{}" d="{path}"/>"#, paint(key)))
            .collect()
    }

    fn shore(&mut self, island: Island) {
        // Front edges of ten neighbouring blocks, looking down from the boat.
        let (edges, turf, rim, cliff) = match island {
            Island::Lobby => ([46, 50, 53, 53, 55, 55, 53, 51, 51, 47], b'g', b'p', b'n'),
            Island::Arena => ([48, 51, 51, 54, 54, 54, 54, 51, 51, 48], b'h', b'v', b'r'),
            Island::Survival => ([48, 50, 55, 55, 55, 53, 53, 55, 51, 47], b'g', b'p', b'n'),
            Island::Harbour => ([47, 51, 54, 54, 52, 46, 43, 43, 45, 48], b'g', b'p', b'r'),
        };
        let rear = [42, 38, 35, 35, 33, 33, 35, 37, 38, 42];
        for (i, bottom) in edges.into_iter().enumerate() {
            let x = 8 + i * 8;
            self.block(x, rear[i], 8, bottom - rear[i], turf);
            self.block(x, bottom, 8, 2, rim);
            self.block(x, bottom + 2, 8, 4, cliff);
            self.block(x, bottom + 6, 8, 2, b'b');
            self.block(x, bottom + 8, 8, 2, b's');
            self.block(x, bottom + 10, 8, 1, b'q');
            if i % 3 == 0 {
                self.block(x + 2, bottom + 2, 2, 2, rim);
                self.block(x, bottom + 4, 3, 2, b'r');
                self.block(x + 2, bottom + 8, 6, 1, b'u');
            } else {
                self.block(x + 5, bottom + 3, 3, 3, b'r');
                self.block(x + 2, bottom + 6, 2, 1, cliff);
            }
        }
        self.stamp(
            3,
            48,
            "
            ...hh
            .hvvvrr
            .vrrrbb
            .vrrrbb
            uaauuss
            ..sss",
        );
        self.stamp(
            83,
            50,
            "
            ...ccvv
            ..hvvrrr
            ..vrrrbb
            .svrrrbb
            usssuuaauu
            ....sss",
        );
        self.block(12, 61, 8, 1, b's');
        self.block(22, 65, 5, 1, b'u');
        self.block(66, 66, 7, 1, b's');
        self.block(76, 63, 3, 1, b'u');
    }

    fn pine(&mut self, x: usize, y: usize) {
        self.stamp(
            x,
            y,
            "
            .....mm.....
            .....mg.....
            ....mmgg....
            ....mggp....
            ...mggppp...
            ...ggpppf...
            ....gpff....
            ..mmggpppp..
            ..mgggpppf..
            .gggpppffff.
            ...gppfff...
            ..mggggppp..
            .mgggggpppf.
            gggpgpppffff
            pppppfffffff
            .....nr.....
            .....nr.....",
        );
    }

    fn lobby(&mut self) {
        self.pine(14, 24);
        self.pine(71, 22);
        // Stone causeway and the light spilling out of the gate.
        self.block(30, 39, 36, 7, b'p');
        self.block(35, 41, 26, 7, b'c');
        self.block(32, 48, 32, 5, b'h');
        self.block(40, 52, 16, 3, b'c');
        self.block(38, 46, 11, 1, b'w');
        self.block(48, 50, 9, 2, b'c');
        self.block(39, 42, 19, 2, b'a');
        self.block(35, 19, 26, 23, b'r');
        for (i, half) in [5, 8, 10, 11].into_iter().enumerate() {
            let y = 21 + i * 2;
            self.block(48 - half, y, 2 * half, 42 - y, b'a');
            self.block(49 - half, y + 1, 2 * half - 2, 41 - y, b'B');
        }
        self.stamp(
            39,
            26,
            "
            ......uuuuuu......
            ....uuussssuBu....
            ..uussssssBBBuBu..
            ..uussssasBBBBBu..
            .uBssssaaaBBBBBuu.
            .uBsssssasBBBBBuu.
            .uBsssBBBBBBBBBuu.
            uuBBBwBBBBBBBuBBuu
            uBBBwwwBBBBBuuBBuu
            uBBBBwBBBBBuaauBuu
            uBBBBBBuuBBBuuBuuu
            uuBBBuuuuuuBuuuuuu
            uuuuuuuuuuuuuuuuaa
            aaaaauuuuaaaaaaaaa
            aaaaaaaaaaaaaaaaww
            wwwwwwwwwwwwwwwwww",
        );

        for x in [26, 60] {
            self.block(x, 20, 10, 24, b'r');
            self.block(x, 22, 8, 18, b'h');
            self.block(x, 22, 3, 18, b'c');
            self.block(x + 5, 24, 2, 14, b'v');
            for y in [22, 39] {
                self.stamp(
                    x - 1,
                    y,
                    "
                    yyyttttoooxx
                    xxnnnnnnnnrr
                    .ccchhhhhvv.",
                );
            }
            self.stamp(
                x - 2,
                42,
                "
                .wwwccccccchh.
                .ccchhhhhhvvv.
                hhvvvvvvvvvrrr
                vvrrrrrrrrrbbb",
            );
        }
        // Stepped blue tiles with gold caps and a diamond above the arch.
        for (row, half) in [5, 10, 15, 20, 24, 27].into_iter().enumerate() {
            let y = 8 + row * 2;
            self.block(48 - half, y, half * 2, 2, b's');
            self.block(48 - half, y, half, 2, b'B');
            self.block(48 - half, y, 5, 1, b'a');
            self.block(43 + half, y, 5, 1, b'u');
        }
        self.block(19, 20, 58, 2, b'n');
        self.block(19, 19, 58, 1, b'y');
        self.stamp(
            40,
            4,
            "
            .......yy.......
            ......yYYt......
            .....yYGGGt.....
            ......oGGo......
            .......nn.......
            ................
            .......yy.......
            ......yyyy......
            .....yyrryt.....
            ....yyrccryt....
            ...yyrcwwcryt...
            ....yyrccryt....
            .....yyrryt.....
            ......oyyo......
            .......xx.......",
        );
        for x in [17, 71] {
            self.stamp(
                x,
                17,
                "
                ..yyoo..
                ..yxxx..
                ..yytt..
                ...nr...
                ...nr...
                ...nr...
                ..rrrr..
                .nxxxxn.
                .xGyyGx.
                .oyYYyo.
                .oyYYyo.
                .oyYYyo.
                .xGyyGx.
                .nxxxxn.
                ..rrrr..
                ...GG...
                ...oo...",
            );
            self.stamp(
                x - 4,
                39,
                "
                ...mgg.....mmg..
                .mmggpp..mmgggp.
                .gggpppgggggpppf
                gggppppggppppfff
                .pppffffppfff...
                ...ff...........",
            );
        }
        // The middle boards project over the water. Keep this end clear
        // for the passenger boat on the wider chart.
        for y in (54..70).step_by(3) {
            self.stamp(
                41,
                y,
                "
                ttyyyttttttoox
                ooootttoooooox
                xxxxxxxxnnnnnn",
            );
        }
        for x in [38, 55] {
            for y in [52, 62] {
                self.stamp(
                    x,
                    y,
                    "
                    yyyyo
                    toxox
                    ooxnn
                    oxnnr
                    xnnrr
                    nnrrr
                    rrbbb",
                );
            }
        }
    }

    fn arena(&mut self) {
        // The near wall is open in the middle so the stairs meet the sand.
        self.block(17, 39, 62, 9, b'o');
        self.block(24, 42, 48, 8, b't');
        self.block(34, 45, 28, 8, b'y');
        self.block(28, 27, 40, 14, b'v');
        self.block(28, 28, 40, 3, b'c');
        self.block(30, 32, 36, 2, b'r');
        for x in (29..68).step_by(7) {
            self.block(x, 24, 4, 5, b'h');
            self.block(x, 24, 4, 1, b'w');
        }
        self.block(38, 29, 20, 12, b'r');
        self.block(40, 30, 16, 11, b'b');
        self.block(42, 31, 12, 10, b'#');

        for (x, team) in [(18, b'R'), (60, b'B')] {
            // Arrow slits in the flanking towers.
            self.stamp(
                x,
                22,
                "
                .wwww..wwww..wwww.
                .cchh..cchh..cchh.
                .cchh..cchh..cchh.
                wwwwwwwwwwwwwwcccc
                cccccccccccccchhhh
                vvvvvvvvvvvvvvrrrr
                .chhhhhhchhhhhvvv.
                .chhhhhhchhhhhvvv.
                .chhbbhhchhbbhvvv.
                .chhbbhhchhbbhvvv.
                .chhbbhhchhbbhvvv.
                .chhbbhhchhbbhvvv.
                .chhhhhhchhhhhvvv.
                .cvvhhhhhvvhhhvvv.
                .chhhhhchhhhhhvvv.
                .chhhhvchhhhhvvvv.
                .ccccccccccccchhh.
                hhhhhhhhhhhhhhvvvv
                vvvvvvvvvvvvvvrrrr",
            );
            self.block(x + 7, 7, 2, 15, b'n');
            self.block(x + 7, 7, 1, 15, b't');
            self.stamp(
                x + 6,
                3,
                "
                .yy.
                yYYo
                yGGo
                .xx.",
            );
            self.block(x + 4, 41, 12, 5, team);
            self.block(x + 6, 42, 8, 1, b'w');
            self.block(x + 8, 43, 4, 1, b'w');
        }
        // Each split pennant carries the same white lozenge.
        self.stamp(
            6,
            8,
            "
            ............iiiiiii
            ...iiiiii..iRRRRRRR
            .iiRRRRRRRRRRRRRRRR
            iRRRRRRRRRRRwRRRRRR
            ..RRRRRRRRRwwwRRRRR
            ....RRRRRRwwRwwRRRR
            ......RRRwwRRRwwRRR
            ....RRRRRRwwRwwRRRR
            ..RRRRRRRRRwwwRRRRR
            RRRRRRRRRRRRwRRRRRR
            .RxxxxRRRRRRRRRRxxx
            ......xxxRRRxxxx...
            .........xxx.......",
        );
        self.stamp(
            69,
            8,
            "
            uuuuuuu............
            BBBBBBBu..uuuuuu...
            BBBBBBBBBBBBBBBBuu.
            BBBBBBwBBBBBBBBBBBu
            BBBBBwwwBBBBBBBBB..
            BBBBwwBwwBBBBBB....
            BBBwwBBBwwBBB......
            BBBBwwBwwBBBBBB....
            BBBBBwwwBBBBBBBBB..
            BBBBBBwBBBBBBBBBBBB
            sssBBBBBBBBBBssssB.
            ...ssssBBBsss......
            .......sss.........",
        );

        // Two steel blades above the tunnel, with the nearer guard in gold.
        for forward in [false, true] {
            for step in 0..17 {
                let x = if forward { 38 + step } else { 54 - step };
                let y = 16 + step;
                let (light, shadow) = if step < 13 {
                    (b'w', b'u')
                } else {
                    (b't', b'n')
                };
                self.block(x, y, 4, 4, b'r');
                self.block(x, y, 3, 3, shadow);
                self.block(x, y, 2, 2, light);
            }
            for step in 0..7 {
                let x = if forward { 54 - step } else { 40 + step };
                self.block(x, 26 + step, 2, 2, b'G');
                self.block(x, 26 + step, 1, 1, b'y');
            }
        }
        self.stamp(
            39,
            43,
            "
            .......wwww.......
            ....wwwwooowww....
            .wwwwwooooowwwwww.
            wwwwooonnnnoooowww
            .wwwwwooooowwwwww.
            ....wwwwooowww....
            .......wwww.......",
        );
        for (x, y) in [(10, 39), (73, 39), (21, 44), (62, 44)] {
            self.stamp(
                x,
                y,
                "
                www....www...
                cch....cch...
                wwwwwwwwwwwcc
                ccccccccccchh
                vvvvvvvvvvvrr
                hhvvhhhhhhvrr
                hhhhhhvvhhvrr
                vvvvvvvvvvvrr",
            );
        }
        for step in 0..4 {
            let x = 40 - step;
            let y = 51 + step * 3;
            self.block(x, y, 96 - 2 * x, 3, b'v');
            self.block(x, y, 96 - 2 * x, 1, b'c');
        }
    }

    fn farm(&mut self) {
        self.pine(72, 23);
        // A log cabin with a long roof running away to the right.
        self.block(46, 26, 34, 18, b'n');
        self.block(47, 29, 19, 14, b't');
        for y in [30, 34, 38, 42] {
            self.block(47, y, 19, 1, b'o');
            self.block(67, y, 12, 1, b'x');
        }
        for x in [46, 64, 78] {
            self.block(x, 29, 3, 15, b'n');
            self.block(x, 29, 1, 15, b'x');
        }
        self.stamp(
            68,
            3,
            "
            ....ccc..
            ....ccccc
            ......ccc
            ..hh.....
            ..hhh....
            .........
            .wwwwww..
            .hhvvvv..
            ..hrrr...
            ..hrrr...
            ..hrrr...
            ..hrrr...",
        );
        for row in 0..8 {
            let y = 14 + row * 2;
            let x = 55 - row * 2;
            self.block(x, y, 17 + 4 * row, 2, b'x');
            self.block(x, y, 3, 2, b'y');
            self.block(56 + row * 2, y, 16, 2, b'i');
            self.block(56 + row * 2, y + 1, 16, 1, b'R');
            self.block(56 + row * 2, y, 2, 2, b'o');
        }
        self.stamp(
            52,
            22,
            "
            ...yy...
            .tttttt.
            .tbnnbt.
            .tnyont.
            .tnyont.
            .tbnnbt.",
        );
        self.stamp(
            51,
            31,
            "
            nnnnnnnnnn
            nbbbbbbbbn
            nbooxxoxbn
            nboxxxoxbn
            nboxxxoxbn
            nboxxxoxbn
            nbnnnnnnbn
            nboxxxyybn
            nboxxxoxbn
            nboxxxoxbn
            nboxxxoxbn
            nbbbbbbbbn
            cccccccccc
            hhhhhhhhhh",
        );
        self.stamp(
            69,
            32,
            "
            bbbbbbbb
            byyxyyxb
            byYxyYxb
            bxxxxxxb
            byyxoyxb
            booxooxb
            bbbbbbbb
            tttttttt",
        );
        self.block(52, 45, 10, 4, b'y');
        self.block(48, 48, 10, 4, b't');
        self.block(51, 50, 5, 1, b'y');

        self.stamp(
            15,
            23,
            "
            ......xn.............nr...
            ......xn............xnr...
            ......xn...........xnr....
            .......xn...ooxn..xnr.....
            .......xxn..oxxn.xnr......
            ........xxnnoxxnxxr.......
            .........xxnoxxxnr........
            ..........nnooxnr.........
            ...........xooxnr.........
            ...........xooxnr.........
            ...........xxxnnr.........
            ...........xoxnnr.........
            ...........xoxnnr.........
            ...........xoxnnr.........
            ..........xxoxnnr.........
            ..........xoxxnnrr........
            ........xxooxxxnnnrr......
            ......xxnnxxnnxxxxnnrr....",
        );
        // Broad, blocky boughs. Each clump has a sunlit top and a shaded face.
        for (x, y) in [(12, 19), (27, 18), (6, 14), (26, 11), (16, 6), (17, 15)] {
            self.stamp(
                x,
                y,
                "
                ...mmmmmmmmmm......
                ...mmgggggggmmmm...
                .mmmmmggggggggggg..
                .mgggggggggggppgg..
                mmmgggggmmgggppppp.
                mggggggggggggpppppp
                ggggppgggggggpppppf
                ggggppggppppppfffpf
                pgggppppppgpppfffff
                pppppppppppfffff...
                ..fffpppffffff.....
                .....fff...........",
            );
        }
        // A blue irrigation trench divides the rows of grain.
        self.block(22, 43, 23, 11, b'n');
        self.block(23, 44, 21, 9, b'x');
        self.block(22, 47, 23, 2, b'u');
        self.block(34, 47, 6, 1, b'a');
        for y in [40, 47] {
            for x in (23..43).step_by(4) {
                self.stamp(
                    x,
                    y,
                    "
                    .y..
                    .Y.y
                    yGyG
                    .yG.
                    .Gg.
                    pgp.",
                );
            }
        }
        self.stamp(
            61,
            43,
            "
            .......ww.........RR...
            ...ii..yy..R......oy...
            ...yy..pg..oy..mm.pgg..
            ..mpgmpggmgpggmggppggg.
            .ggpggggggppggggppppppp
            gggggpppggpppgpppffpp..
            .pppp...pp..ppf........",
        );
        self.stamp(
            12,
            42,
            "
            .....RR...
            .ww..yo..m
            .yy..p..mg
            .gpmpgmmgg
            mgpgppggpp
            gggpppppff",
        );
    }

    fn harbour(&mut self) {
        self.pine(14, 23);
        self.pine(71, 22);
        self.pine(77, 29);

        // Two short flares on the glass, broken where the light falls off.
        self.stamp(
            7,
            11,
            "
            .......oooyy.....
            ...........yyyyyy
            tty..oyyyyyYYYYYY
            .........oyyyyy..
            .......oo........",
        );
        self.stamp(
            42,
            11,
            "
            ..yyoo....
            yyyyyy....
            YYYYyy..oo
            .yyyo.....",
        );
        // A lantern with a gold cap, a striped tower and a lit door.
        self.stamp(
            20,
            1,
            "
            ............yy............
            ...........yYYo...........
            ............Gx............
            ...........auss...........
            .........auuBBssr.........
            .......auuuBBBsssvr.......
            .....auuuBBBBBssssvrr.....
            ...auuuBBBBsssBsssssvrr...
            ..uuBBBBBsssssssssssvvrr..
            ..yyyyytttttoooooooxxxxx..
            ...nxxxxxxxxxxxxxxxnnnn...
            ....xGyyxyyyYyyyxGGoox....
            ....xYyyxyYYYYYyxGGyox....
            ....xYyyxYYwwwYYxGGyox....
            ....xYyyxyYYYYYyxGGyox....
            ....xGyyxyyyyyyyxGGoox....
            .oyyyttttttttttooooooxxxn.
            .nnxxxxxxxxxxxxnnnnnnnnnr.
            ...vvhhhhhhhhhhhvvvvvrr...
            ....ccccccccccchhhhhvv....
            ....wwwYYYYwwwccchhhvv....
            ....wwwwwwwwwwccchhhvv....
            ....wwwwwwwwwwccchhhvv....
            ....wwwwwwwwwwccchhhvv....
            ...oooooiiiiiRRRRRxxxnn...
            ...iiiiiRRRRRRRRRRxxxnn...
            ...iiiiiRRRRRRRRRRxxxnn...
            ...iiiiiRRRRRRRRRRxxxnn...
            ...iiiiiRRRRRRRRRRxxxnn...
            ...iiiiiRRRRRRRRRRxxxnn...
            ..wwwwwwwwwwwwccchhhhvvv..
            ..wwwwwwwwwwwwccchhhhvvv..
            ..wwwwwwwwwwwwccchhhhvvv..
            ..wwwwwwwnnnnnnnchhhhvvv..
            ..wwwwwwnxxoooxxnchhhvvv..
            ..wwwwwwnxGyYyGxnchhhvvv..
            .wwwwwwwnxGyYyGxnchhhvvvv.
            .wwwwwwwnxGyYyGxnchhhvvvv.
            .wwwwwwwnxGyYyGxnchhhvvvv.
            .wwwwwwwnxGyYyGxnchhhvvvv.
            cccchhhhnxGyyyGxnvvvvvvvrr
            hhhvvvvvnoGyyyGonrrrrrrrbb
            vvrrrrrrnyyyyyyynbbbbbbbbb",
        );
        self.stamp(
            10,
            38,
            "
            .....mmgg....mmg..
            .mmgggggp...mgggp.
            .ggggpgppgmmgggppf
            gggppppppgggppppff
            gpppppfffpppppff..
            pppffff...ffff....",
        );
        // A rescue ring hangs from the timber near the steps.
        self.stamp(
            12,
            41,
            "
            ....ttnn....
            ...wwiiww...
            ..wwwRRwww..
            .wwwxxxxwwc.
            .iiinrrnRRR.
            .iirrbbrnRR.
            .RRrrbbrnRR.
            .RRRnnnnRRR.
            .cccxxxxcch.
            ..cccRRcch..
            ...hhRRhh...
            ....rrrr....",
        );
        self.stamp(
            25,
            44,
            "
            ....yyYYYYyy....
            ....ooooooxx....
            ..yyyyyyyyyytt..
            ..ooxxxoooooxx..
            yyyyytttttttttoo
            oooooooxxxxxxxnn
            ..ppgg.......ppp
            ..mgg....mg..ppp",
        );

        self.stamp(
            43,
            37,
            "
            ...mm...mggggp.....mggggg...
            ..mgggmgggppppp.mmggggpppp..
            .mgggggpggpgppggggggppppfff.
            ggpgpppppppfpppgppppfffffff.
            pgpppppfpffffpppfffffffffff.
            pppfppfff...pfpfff.....ff...",
        );
        // Broken reflections of the beacon and pilings.
        self.stamp(
            26,
            60,
            "
            ...ooooo.....sssssssssssss....ssssssssssssssssssssss...
            .sssyyyu.....qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq..
            .....tttto.....sss.....uuu...........ssss.......ssss...
            ....oooyyy...........sss........uuuaaa....sss..........
            ..uuuyyyuuuu..........................ss.........sss...
            .......tt..........uuaa....ss.................uuu......
            ..sssooooo...............sss.......................ss..
            .....yyy....ss....................uuaaa................
            ........tt.............................................
            ....ooo................................................",
        );
        // A jetty crosses the deep side of the inlet.
        self.block(37, 46, 45, 10, b'n');
        for y in [46, 49, 52] {
            self.block(37, y, 45, 1, b't');
            self.block(37, y + 1, 45, 1, b'o');
        }
        for x in [39, 73] {
            self.stamp(
                x,
                50,
                "
                .yyyyyo.
                ttttoooo
                ooxxxxxn
                oxnnxxnr
                oxnnxxnr
                oxnnxxnr
                oxnnxxnr
                xxnnnnnr
                xnnnnnrr
                nnrrrrrb
                rrrrbbbb
                .ssssss.
                ..uuaa..",
            );
        }
        // Two harbour keepers and the reply to a call for help.
        self.stamp(
            45,
            33,
            "
            ...yyyyy...........BBBB...
            ..yGGGGGo.........cwwwwc..
            ..yyyyyyyy.......cwwwwwwc.
            ..nnttttn........rrttttnr.
            ..nttbtbt....tt..tbtbttnr.
            ..ntttttt....to..ttttttrr.
            ...xoooox....uBB.xoooox...
            ..yywwyyo.....uBBBwwBBBBr.
            .tyyGGGGxt.....sBBuBBBBrt.
            .ttGGGGG.t......sBBBBBrrt.
            ...qqqqq.........rrrrrrr..
            ...qq.qq.........rr..rr...
            ..www.ww.........ww..www..
            ..rrr.rr.........rr..rrr..",
        );
        self.stamp(
            52,
            14,
            "
            ..wwwwwwwwwwwwwwww..
            .wwwwwwwwwwwwwwwwww.
            wwwwwwwwwwwwwwwwwwwh
            wwwwwiiiwwwwiiiwwwwh
            wwwwiiRRRwwiRRRRwwwh
            wwwwiRRRRRRRRRRRwwwh
            wwwwRRRRRRRRRRRRwwwh
            wwwwwRRRRRRRRRRwwwwh
            wwwwwwRRRRRRRRwwwwwh
            wwwwwwwRRRRRRwwwwwwh
            wwwwwwwwRRRRwwwwwwwh
            wwwwwwwwwRRwwwwwwwwh
            wwwwwwwwwwwwwwwwwwwh
            .wccccccccccwwwwcch.
            ..hhhhhhhhhhwwwchh..
            .............wwh....
            ..............wh....",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_island_fits_the_grid_and_uses_known_inks() {
        for island in [
            Island::Lobby,
            Island::Arena,
            Island::Survival,
            Island::Harbour,
        ] {
            let drawing = island.drawing();
            assert!(drawing.contains("<path"), "{island:?} is empty");
            assert!(!drawing.contains("none"), "{island:?} has an unknown ink");
        }
    }

    #[test]
    fn harbour_has_light_in_the_beacon_and_water_below_the_jetty() {
        let mut island = Pixels::empty();
        island.shore(Island::Harbour);
        island.harbour();
        assert_eq!(island.0[14][33], b'w');
        assert_eq!(island.0[62][43], b'a');
        assert_eq!(island.0[HEIGHT - 1], [0; WIDTH]);
    }
}
