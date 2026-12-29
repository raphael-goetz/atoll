//! Permanent identities. The same colour roles apply to every size of an actor.

use atoll_tide::{Ink, ink::*};

type Ramp = [Ink; 5];
const SKIN: [Ramp; 6] = [
    [PINK_5, WOOD_3, WOOD_5, WOOD_6, GOLD_3],
    [RED_3, RED_6, WOOD_5, WOOD_8, GOLD_3],
    [PINK_1, RED_1, WOOD_2, WOOD_3, WOOD_4],
    [RED_1, WOOD_2, WOOD_3, WOOD_4, WOOD_5],
    [PINK_2, PINK_5, RED_9, WOOD_7, WHITE_2],
    [MAGENTA_1, PINK_1, RED_1, WOOD_2, WOOD_3],
];
const HAIR: [Ramp; 9] = [
    [MAGENTA_1, RED_1, RED_2, RED_4, RED_6],
    [ORANGE_1, ORANGE_2, ORANGE_3, GOLD_2, GOLD_3],
    [STONE_2, MAGENTA_1, PINK_2, PINK_5, WOOD_4],
    [PINK_1, RED_2, RED_4, ORANGE_2, GOLD_2],
    [VIOLET_1, VIOLET_2, VIOLET_6, VIOLET_16, PINK_10],
    [VIOLET_6, STONE_5, VIOLET_19, WHITE_1, WHITE_3],
    [INDIGO_1, INDIGO_5, INDIGO_11, INDIGO_14, SKY_10],
    [PINK_2, PINK_3, PINK_6, PINK_8, PINK_11],
    [MAGENTA_1, WOOD_1, WOOD_2, WOOD_3, WOOD_5],
];
const SHIRT: [Ramp; 10] = [
    [PINK_1, RED_2, RED_5, RED_7, RED_9],
    [BLUE_3, BLUE_10, BLUE_15, BLUE_18, SKY_10],
    [SKY_1, LEAF_1, LEAF_4, LEAF_7, LEAF_8],
    [RED_1, ORANGE_1, ORANGE_3, GOLD_2, GOLD_3],
    [INDIGO_1, VIOLET_5, VIOLET_14, VIOLET_18, WHITE_1],
    [INDIGO_1, INDIGO_8, INDIGO_12, BLUE_17, SKY_10],
    [BLUE_3, SKY_3, SKY_7, SKY_9, SKY_10],
    [PINK_1, PINK_3, PINK_7, PINK_10, PINK_11],
    [INDIGO_2, SKY_1, TEAL_1, TEAL_2, WHITE_3],
    [VIOLET_2, PINK_5, RED_9, WOOD_6, WHITE_2],
];
const TROUSERS: [[Ink; 3]; 4] = [
    [BLUE_1, INDIGO_2, INDIGO_11],
    [VIOLET_1, VIOLET_2, VIOLET_6],
    [MAGENTA_1, RED_1, WOOD_2],
    [BLUE_2, BLUE_5, BLUE_14],
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Extra {
    Scarf,
    Bun,
    Cape,
    Satchel,
    Hood,
    Band,
    Ponytail,
    Cap,
    Specs,
    Crown,
    Helm,
    Hat,
}
use Extra::*;

/// An islander's consistent appearance, including clothing and accessories.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Person {
    pub(super) skin: Ramp,
    pub(super) hair: Ramp,
    pub(super) style: usize,
    pub(super) shirt: Ramp,
    pub(super) pants: [Ink; 3],
    pub(super) extra: Extra,
    pub(super) phase: u8,
}

impl Person {
    /// The first seven are the recurring cast. Higher numbers dress a whole crowd.
    #[must_use]
    pub fn nth(n: u32) -> Self {
        let seed = n.wrapping_mul(0x9e37_79b9);
        let (skin, hair, style, shirt, pants, extra) = match n {
            0 => (0, 0, 0, 0, 0, Scarf),
            1 => (1, 1, 1, 1, 3, Bun),
            2 => (2, 2, 5, 2, 1, Cape),
            3 => (0, 3, 1, 3, 2, Satchel),
            4 => (4, 4, 3, 4, 0, Hood),
            5 => (1, 1, 0, 5, 0, Band),
            6 => (0, 3, 1, 6, 3, Ponytail),
            7 => (3, 8, 4, 8, 2, Hat),
            8 => (1, 3, 4, 6, 0, Specs),
            9 => (0, 1, 1, 3, 2, Crown),
            10 => (2, 2, 4, 5, 0, Helm),
            11 => (5, 2, 2, 7, 3, Band),
            _ => {
                let pick = |shift: u32, len: usize| (seed >> shift) as usize % len;
                let accessories = [
                    Scarf, Bun, Cape, Satchel, Hood, Band, Ponytail, Cap, Specs, Crown, Helm, Hat,
                ];
                (
                    pick(5, SKIN.len()),
                    pick(10, HAIR.len()),
                    pick(15, 6),
                    pick(20, SHIRT.len()),
                    pick(26, TROUSERS.len()),
                    accessories[pick(0, accessories.len())],
                )
            }
        };
        Self {
            skin: SKIN[skin],
            hair: HAIR[hair],
            style,
            shirt: SHIRT[shirt],
            pants: TROUSERS[pants],
            extra,
            phase: (seed >> 24) as u8,
        }
    }

    /// Dress the same islander for the arena, with a red or blue team kit.
    #[must_use]
    pub fn team(n: u32, red: bool) -> Self {
        let mut p = Self::nth(n);
        p.shirt = SHIRT[usize::from(!red)];
        p.pants = TROUSERS[if red { 1 } else { 0 }];
        p.extra = [Scarf, Ponytail, Band, Cap, Scarf, Bun, Cape, Specs][n as usize % 8];
        p
    }

    /// Replace only the paint ramps, preserving details such as gold trim.
    pub(super) fn swap(&self) -> [Ink; 256] {
        let mut map = [0; 256];
        for (src, dst) in [
            (SKIN[0], self.skin),
            (HAIR[0], self.hair),
            (SHIRT[1], self.shirt),
        ] {
            for (s, d) in src.into_iter().zip(dst) {
                map[s as usize] = d;
            }
        }
        for detail in [PINK_1, ORANGE_1, ORANGE_3, WHITE_2, GOLD_2] {
            map[detail as usize] = detail;
        }
        map
    }
}
