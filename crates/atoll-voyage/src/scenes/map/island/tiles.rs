//! Face-sized tiles. Shared materials have a dark seam on the trailing
//! edge and a glint on the leading one, like the balcony masonry.

use atoll_tide::{
    ink::*,
    voxel::{Texture, Tile},
};

const FLAGSTONE: Tile = [
    b"....++.-",
    b".+.....-",
    b"........",
    b"........",
    b".......-",
    b"....-..-",
    b".....-.-",
    b"--------",
];

pub(super) static BRICK: Texture = Texture {
    top: FLAGSTONE,
    side: [
        b"+.....-+",
        b"......-.",
        b".....--.",
        b"--------",
        b"..-++...",
        b"..-.....",
        b".--.....",
        b"--------",
    ],
    accent: [0; 6],
};

const BOARDS: Tile = [
    b".++.....",
    b".......-",
    b"....---.",
    b"--------",
    b".....++.",
    b"-.......",
    b"..--....",
    b"--------",
];

pub(super) static PLANK: Texture = Texture {
    top: BOARDS,
    side: BOARDS,
    accent: [0; 6],
};

pub(super) static LOG: Texture = Texture {
    top: [
        b"--------",
        b"-++++++-",
        b"-+----+-",
        b"-+-.+-+-",
        b"-+-.+-+-",
        b"-+--..+-",
        b"-++++++-",
        b"--------",
    ],
    side: [
        b".+..-..-",
        b".+..-..-",
        b"....-..-",
        b"..-.+..-",
        b"..-....-",
        b".+-..-.-",
        b".....-.-",
        b"--------",
    ],
    accent: [0; 6],
};

pub(super) static SOD: Texture = Texture {
    top: [
        b"....++..",
        b".....+..",
        b"..-.....",
        b"........",
        b"........",
        b"........",
        b"..++..-.",
        b"......--",
    ],
    side: [
        b".++.....",
        b".......-",
        b"-...-..-",
        b"x-.-o.-x",
        b"xo-xx-ox",
        b"Xxoxoxxo",
        b"xxxXxxxo",
        b"oooooooO",
    ],
    accent: [MAGENTA_1, RED_1, WOOD_2, WOOD_3, WOOD_4, WOOD_5],
};

const LEAF: Tile = [
    b"+.+.....",
    b"..+..--.",
    b"-......-",
    b"...==..-",
    b"....-...",
    b".+....+-",
    b"....-..-",
    b".---.---",
];

pub(super) static LEAVES: Texture = Texture {
    top: LEAF,
    side: LEAF,
    accent: [0; 6],
};

pub(super) static PANE: Texture = Texture {
    top: FLAGSTONE,
    side: [
        b"xxxxxxxx",
        b"x+..x+.x",
        b"x...x..x",
        b"x...x..x",
        b"xxxxxxxx",
        b"x..+x..x",
        b"x...x.+x",
        b"oooooooo",
    ],
    accent: [MAGENTA_1, RED_1, ORANGE_1, ORANGE_2, WOOD_3, ORANGE_3],
};
