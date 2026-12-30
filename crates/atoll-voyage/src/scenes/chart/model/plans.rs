//! Facades in shared eight-pixel tiles, arranged in HTML list order.

const GATE: &[&str] = &[
    "     y     ",
    "   qqqqq   ",
    " MMqPPPqMM ",
    "MMMqPPPqMMM",
    " MMqPPPqMM ",
    " lnqPPPqnl ",
    "*l qqqqq l*",
];
const ARENA: &[&str] = &[
    "b b     b b",
    "bbb b b bbb",
    "vovbbbbbvov",
    "vRvbbbbbvUv",
    "vnvb   bvnv",
    "bbbl   lbbb",
];
const TOWN: &[&str] = &[
    "    c      ",
    "   rrr   pp",
    "  rrrrr  ln",
    " rrrrrrr l ",
    "  wowow  l ",
    " RwRwRwR l ",
    "  l k l  l ",
    "B l C l Bll",
];
const TOWER: &[&str] = &[
    "      y    ",
    "     uuu   ",
    "    uuuuu  ",
    "     ooo   ",
    "    _uuu_  ",
    " LL  www   ",
    "LLL  uou   ",
    " Lu uwwwu  ",
    " uuuuuwuu  ",
    " lwolwDww *",
];
const FARM: &[&str] = &[
    "      r    ",
    "     rrr   ",
    "    rrrrr  ",
    " LL  www   ",
    "LLL  wlw   ",
    " LL  www   ",
    " lr lwowwl ",
    "rrr lwDwwl*",
];
const PORT: &[&str] = &[
    "        R  ",
    "   rr   l  ",
    "  rrrr plpp",
    " rrrrrr l n",
    " lwowwl l  ",
    " lwwwEl l f",
    "BlwwwDl l B",
];
const SHORT_TOWER: &[&str] = &[
    "     uuu   ",
    "    uuuuu  ",
    "     ooo   ",
    " LL  uuu   ",
    "LLL  www   ",
    " Lu uuwuu  ",
    " lwolwDww *",
];
const SITES: [&[&str]; 6] = [GATE, ARENA, TOWN, TOWER, FARM, PORT];

// On the shortest cards use five-storey silhouettes and a single foundation
// course. The masonry and people stay at the same scale as on the big chart.
const LOW: [&[&str]; 6] = [
    &[
        "   qqqqq   ",
        " MMqPPPqMM ",
        " MMqPPPqMM ",
        " lnqPPPqnl ",
        " l qqqqq l ",
    ],
    &[
        " b b   b b ",
        " bRbbbbbUb ",
        " bobbbbbob ",
        " bnb   bnb ",
        " bbl   lbb ",
    ],
    &[
        "   rrr  pp ",
        "  rrrrr ln ",
        "  wowow l  ",
        " RwRwRwRl  ",
        " Bl C l B  ",
    ],
    &[
        "    uuuuu  ",
        "     ooo   ",
        " LL  uuu   ",
        " Lu uwwwu  ",
        " lwolwDww  ",
    ],
    &[
        "     rrr   ",
        " LL rrrrr  ",
        " LL  wlw   ",
        " lr lwowl  ",
        " rrrlwDwl* ",
    ],
    &[
        "  rrr      ",
        " rrrrr plp ",
        " lwowl  ln ",
        " lwwEl  l  ",
        "BlwwDl  lB ",
    ],
];

pub(super) fn facade(index: usize, height: i32) -> &'static [&'static str] {
    if height < 104 {
        LOW[index]
    } else if index == 3 && height < 124 {
        SHORT_TOWER
    } else {
        SITES[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::blocks;

    #[test]
    fn facades_have_eleven_columns_and_only_known_tiles() {
        for rows in SITES.into_iter().chain(LOW).chain([SHORT_TOWER]) {
            for row in rows {
                assert_eq!(row.len(), 11, "{row:?}");
                for c in row.chars().filter(|&c| c != ' ') {
                    assert!(blocks::tile(c, 8).is_some(), "unavailable tile {c}");
                }
            }
        }
    }
}
