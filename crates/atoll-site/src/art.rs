//! All coordinates are on the same pixel grid. The island portraits below the
//! fold are the same drawings as the four stops on the map.

use crate::islands::Island;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Picture {
    Map,
    Arena,
    Survival,
    Lobby,
    Support,
    Manor,
}

pub(crate) const PICTURES: [Picture; 6] = [
    Picture::Map,
    Picture::Arena,
    Picture::Survival,
    Picture::Lobby,
    Picture::Support,
    Picture::Manor,
];

impl Picture {
    pub(crate) fn file(self) -> &'static str {
        match self {
            Self::Map => "network.svg",
            Self::Arena => "arena.svg",
            Self::Survival => "survival.svg",
            Self::Lobby => "lobby.svg",
            Self::Support => "support.svg",
            Self::Manor => "ghost-house.svg",
        }
    }

    pub(crate) fn alt(self) -> &'static str {
        match self {
            Self::Map => {
                "A boat approaches the lobby. Players follow dotted routes between four island servers in a dark sea."
            }
            Self::Arena => "Red and blue banners fly above a stone arena.",
            Self::Survival => "A tree shades a cottage and rows of crops.",
            Self::Lobby => "Lanterns light the lobby gate at the end of a wooden pier.",
            Self::Support => "Two players on a jetty exchange private messages.",
            Self::Manor => "A pale figure looks out of the manor’s only lit window.",
        }
    }

    pub(crate) fn svg(self) -> String {
        let (width, height, drawing) = match self {
            Self::Map => (320, 224, network()),
            Self::Arena => (96, 72, Island::Arena.drawing()),
            Self::Survival => (96, 72, Island::Survival.drawing()),
            Self::Lobby => (96, 72, Island::Lobby.drawing()),
            Self::Support => (96, 72, support()),
            Self::Manor => (128, 88, haunted()),
        };
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" shape-rendering="crispEdges" role="img"><title>{}</title>{drawing}</svg>"#,
            self.alt()
        )
    }
}

// Label centres sit just below each shore. The HTML labels keep the shared
// Tiny5 face and stay readable when the map shrinks down to a phone screen.
pub(crate) const STOPS: [(Island, &str, u16, u16); 4] = [
    (Island::Lobby, "Lobby", 57, 134),
    (Island::Arena, "Arena", 154, 76),
    (Island::Survival, "Survival", 261, 128),
    (Island::Manor, "Ghost House", 165, 201),
];

fn network() -> String {
    let mut scene = String::from(SEA);
    scene.push_str(&ripples());
    // Each route is a quadratic curve. The same coordinates drive both the
    // path of the traveller and the painted dashes, including the still frame.
    for (name, path, color, delay) in [
        ("out", "M83 106Q94 69 126 60", "#FFB900", 7),
        ("home", "M137 177Q108 162 89 119", "#F52A89", 10),
        ("farm", "M184 61Q220 66 233 100", "#00D98B", 8),
        ("night", "M232 113Q223 156 196 175", "#8C78DC", 5),
    ] {
        scene.push_str(&route(name, path, color, delay));
    }
    for (island, _, x, y) in STOPS {
        scene.push_str(&format!(
            "<g transform='translate({} {})'>{}</g>",
            x - 48,
            y - 72,
            island.drawing()
        ));
    }
    scene.push_str(BOAT);
    scene.push_str(&person("#3385FF", 37, 173));
    scene.push_str(&person("#FF3346", 44, 173));
    scene.push_str("</g></g>");
    scene
}

// Stepped bands of deep water taper into individual wave crests at the edge.
// A transparent perimeter lets the page canvas show through in either theme.
// Everything stops within 80 seconds and rests in the still frame: there and
// back three times, and three and a half trips to end halfway along a route.
const SEA: &str = r##"
<style>
@media screen and (prefers-reduced-motion:no-preference) {
  .tide {animation:tide 6s steps(4) 6 alternate}
  .boat {animation:moor 13s steps(14) 6 alternate}
  .heel {animation:walk .45s steps(2) 128 alternate}
}
@keyframes tide {to {opacity:.42}}
@keyframes moor {to {transform:translate(4px,-6px)}}
@keyframes walk {to {transform:translateY(-1px)}}
</style>
<path fill="#061327" d="M37 148h47v47H63v4H31v-3H15v-4H6v-8h5v-6H7v-8h9v-7h21z"/>
<path fill="#0A2545" d="M29 163h37v18H56v7H16v-6h-4v-5h11v-6h6z"/>
<path fill="#061327" d="M92 12h26V7h31V4h34v5h19v7h19v7h23v5h-9v5h29v8h21v6h-8v4h20v7h10v10h-5v7h11v9h-5v8h11v15h-7v6h5v10h-8v9h-9v10h-16v7h7v5h-23v8h9v6h-22v7h-14v9h-20v6h6v6h-18v7h-16v5h-29v6h-33v-5h-18v-6h-24v-7H68v-6H42v-4H24v-8H13v-7h9v-6H8v-9h19v-6H17v-6h13v-7H16v-7H5v-10h7v-7H2V99h7V88h11V77h-7v-6h19V60h10v-6h18v-8h14v-5H63v-5h25v-7h12v-8H78v-4h14z"/>
<path fill="#0A2545" d="M107 38h9V26h17V16h34v5h23v6h15v9h18v7h18v8h25v7h-5v6h23v7h14v9h-5v5h12v14h-6v8h8v8h-12v10h-8v8h-22v7h-13v8h-14v11h-15v7h-11v8h7v5h-22v12h-17v8h-34v-6h-18v-9h-14v-6H99v-6H71v-7H40v-8h10v-7H38v-11h13v-6H31v-9H17v-11h7V99h-7v-7h18V79h20V68h18v-8h17v-8h17z"/>
<path fill="#0C3356" d="M87 81h17V69h20V57h17V45h26v6h17v11h22v10h14v12h25v8h13v11h12v12h-18v12h-18v13h-14v6h-19v9h-17v7h-36v-7h-21v-8h-17v-10H91v-11H64v-8H47v-13h20V92h20z"/>
<path fill="#104264" d="M124 92h15v-7h22v4h14v6h15v-5h15v10h9v8h-8v8h-20v7h-23v-4h-13v-6h-19v5h-16v-7H99v-6h13v-6h12z"/>
<path fill="#17476B" d="M12 61h14v2H12zM36 48h14v2H36zM43 44h5v1h-5zM66 26h8v1h-8zM228 16h10v1h-10zM243 20h15v2h-15zM287 36h9v2h-9zM295 33h4v1h-4zM302 146h11v2h-11zM278 174h8v2h-8zM243 190h14v2h-14zM72 201h10v1H72zM52 197h13v2H52zM28 193h7v1h-7zM0 148h11v2H0z"/>
<path fill="#4260AC" d="M53 51h11v2H53zM62 50h6v1h-6zM235 47h20v1h-20zM212 167h11v1h-11zM76 171h14v1H76zM129 112h12v1h-12z"/>
<path fill="#A2F2FF" d="M47 36h4v1h2v1h2v-1h2v-1h3v1h-2v1h-2v2h-3v-1h-2v-1h-2v-1h-2zM65 31h3v1h2v1h2v-1h4v1h-3v1h-2v1h-2v-1h-1v-1h-2v-1h-1zM253 166h2v1h2v1h2v-1h2v-1h3v1h-2v1h-2v1h-1v1h-2v-1h-1v-1h-2v-1h-1z"/>
"##;

fn ripples() -> String {
    // Stable positions, grouped by colour to keep the SVG small.
    let mut paths = [String::new(), String::new(), String::new()];
    for row in 0..24 {
        for col in 0..10 {
            let hash = (row * 157 + col * 269 + row * col * 13) % 521;
            let x = 14 + col * 29 + hash % 15;
            let y = 16 + row * 8 + hash % 5;
            if (x - 156_i32).abs() + (y - 108_i32).abs() * 3 / 2 > 169 {
                continue;
            }
            let tone = if hash % 11 == 0 {
                2
            } else {
                (hash % 2) as usize
            };
            let width = if tone == 2 { 3 } else { 3 + hash % 8 };
            paths[tone].push_str(&format!("M{x} {y}h{width}v1h-{width}z"));
        }
    }
    format!(
        r##"<path fill="#17476B" d="{}"/><path fill="#215380" d="{}"/><path class="tide" fill="#52BEF5" d="{}"/>"##,
        paths[0], paths[1], paths[2]
    )
}

fn route(name: &str, path: &str, color: &str, delay: u8) -> String {
    // Negative delays put travellers partway along the routes on first paint.
    // The fallback transform is for viewers without CSS motion paths.
    let (x, y) = match name {
        "out" => (99, 75),
        "home" => (110, 155),
        "farm" => (211, 72),
        _ => (219, 148),
    };
    format!(
        r##"
<path d="{path}" fill="none" stroke="#A2F2FF" stroke-width="1.5" stroke-dasharray="2 3"/>
<style>
@supports (offset-path:path("M0 0H1")) {{
  .{name} {{transform:none;offset-path:path("{path}");offset-rotate:0deg;offset-distance:50%;offset-anchor:0 0}}
  @media screen and (prefers-reduced-motion:no-preference) {{
    .{name} {{animation:{name} 18s steps(72) -{delay}s 3.5}}
  }}
}}
@keyframes {name} {{0% {{offset-distance:0%}} 100% {{offset-distance:100%}}}}
</style>
<g class="{name}" transform="translate({x} {y})">{}</g>"##,
        person(color, 0, 0)
    )
}

fn person(color: &str, x: i32, y: i32) -> String {
    format!(
        r##"<g transform="translate({x} {y})">
<path fill="#061327" d="M-3 -11h6v5h1v4H2v3h-5v-3h-1v-4h1z"/>
<path fill="{color}" d="M-2 -10h4v1h-4zM-3 -6h6v3h-6z"/>
<path fill="#FFBC7A" d="M-2 -9h4v3h-4zM-3 -4h1v2h-1zM2 -4h1v2H2z"/>
<path fill="#211E3F" d="M-2 -8h1v1h-1zM1 -8h1v1H1z"/>
<path fill="#F2EAFF" d="M-2 -2h1v2h-1z"/><path class="heel" fill="#F2EAFF" d="M1 -2h1v2H1z"/>
</g>"##
    )
}

const BOAT: &str = r##"<g transform="translate(-5 10)"><g class="boat">
<path fill="#216269" d="M17 179h33v2H17zM23 183h19v1H23z"/>
<path fill="#52BEF5" d="M12 181h8v1h-8zM7 184h5v1H7zM22 179h27v1H22zM51 177h5v1h-5z"/>
<path fill="#322A59" d="M19 171h36v2h-3v3h-4v2H26v-2h-4v-3h-3z"/>
<path fill="#FFA978" d="M18 170h36v2H18zM23 173h28v1H23zM27 175h20v1H27z"/>
<path fill="#FFBC7A" d="M30 147h2v23h-2z"/>
<path fill="#F2EAFF" d="M29 151v17H16v-2h2v-3h2v-3h2v-3h2v-2h2v-2h1v-2z"/>
<path fill="#C9B7FF" d="M33 153h2v3h2v3h2v3h-6zM16 167h13v1H16z"/>
<path fill="#FF3346" d="M30 147h-9v1h2v1h-2v1h9z"/>
"##;

fn support() -> String {
    format!(
        r##"
<path fill="#17476B" d="M6 57h22v-3h43v2h13v4h-8v3H26v-2H6zM36 66h23v1H36z"/>
<path fill="#52BEF5" d="M15 61h16v1H15zM38 60h20v1H38zM67 64h12v1H67zM82 54h9v1h-9z"/>
<path fill="#322A59" d="M15 48h66v6H15zM21 54h5v5h-5zM69 54h5v5h-5z"/>
<path fill="#FFA978" d="M15 46h66v3H15zM17 50h62v1H17zM20 44h6v2h-6zM69 44h6v2h-6z"/>
<path fill="#FFDC74" d="M15 46h66v1H15zM17 49h10v1H17zM66 49h13v1H66z"/>
<path fill="#754560" d="M18 29h3v17h-3zM76 37h3v9h-3zM25 51h2v3h-2zM46 51h2v3h-2zM66 51h2v3h-2z"/>
<path fill="#FFBC7A" d="M18 30h1v15h-1zM76 37h3v1h-3zM20 42h6v1h-6zM70 44h7v1h-7z"/>
<path fill="#322A59" d="M15 30h9v8h-9zM17 28h5v2h-5z"/>
<path fill="#FFB900" d="M16 31h7v5h-7zM18 56h5v1h-5zM21 59h5v1h-5z"/>
<path fill="#FFF1C2" d="M18 31h3v4h-3z"/>
<path fill="#40AE91" d="M79 40h2v5h-2zM81 42h3v2h-3zM82 40h3v2h-3z"/>
<path fill="#86E3AE" d="M80 36h2v5h-2zM82 38h3v2h-3z"/>
<g transform="translate(36 47) scale(2)">{}</g><g transform="translate(60 47) scale(2)">{}</g>
<path fill="#86E3AE" d="M14 6h30v14h-8v4h-3v-2h-3v-2H14z"/>
<path fill="#A2F2FF" d="M53 8h26v13H65v2h-3v2h-3v-4h-6z"/>
<path fill="#17152C" d="M19 10h20v2H19zM19 15h13v2H19zM59 13h3v3h-3zM65 13h3v3h-3zM71 13h3v3h-3z"/>
"##,
        person("#00D98B", 0, 0),
        person("#8C78DC", 0, 0)
    )
}

fn haunted() -> String {
    format!(
        r##"<style>
.figure {{opacity:.65}}
@media screen and (prefers-reduced-motion:no-preference) {{
 .lantern {{animation:flicker 5s steps(3) 2}}
 .figure {{animation:visitor 10s steps(5) 1}}
}}
@keyframes flicker {{0%,27%,34%,41%,100%{{opacity:1}} 31%,38%{{opacity:.48}} 70%{{opacity:.85}}}}
@keyframes visitor {{0%,20%,53%,75%{{opacity:0}} 27%,45%{{opacity:1}} 100%{{opacity:.65}}}}
</style>
<path fill="#322A59" d="M13 44h13v-9h5v-6h7v-8h6v-8h29v8h13v7h7v9h6v6h13v7h9v8H8v-5h5z"/>
<path fill="#514197" d="M6 49h23v1H6zM89 33h19v1H89zM20 34h17v1H20zM88 60h30v1H88zM16 82h36v1H16zM74 84h17v1H74z"/>
<path fill="#8C78DC" d="M14 30h2v2h-2zM26 14h1v1h-1zM8 38h1v1H8zM113 25h1v1h-1zM105 15h2v2h-2zM92 6h1v1h-1z"/>
<g transform="translate(16 8)">{}</g>"##,
        Island::Manor.drawing()
    )
}
