//! Elevations on the island grid. The three parts meet at the grass line
//! and the waterline. The shrunken views omit whole bays of each building.

pub(super) type Rows = &'static [&'static str];

#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub(super) roof: Rows,
    pub(super) cliff: Rows,
    pub(super) root: Rows,
}

impl Plan {
    pub(super) fn columns(self) -> i32 {
        self.cliff[0].len() as i32
    }
}

/// Keep the wider shore on shallow cards. Removing a storey and the top
/// course of leaves buys room for the water without shrinking the gate.
pub(super) fn for_grid(cols: i32, rows: i32, size: i32) -> [Plan; 5] {
    if cols >= 40 && rows >= 23 {
        LARGE
    } else if size == 8 && cols >= 40 && rows >= 20 {
        let mut plans = LARGE;
        plans[0].roof = &LARGE[0].roof[1..];
        plans[0].root = &LARGE[0].root[..5];
        plans[1].roof = &[
            "   uuu   ",
            "  uuuuu  ",
            "   GoG   ",
            "  _____  ",
            "   uuu   ",
            "   www   ",
            "  wwEww L",
            " *uwDwuLM",
        ];
        plans
    } else if cols >= 23 && rows >= 17 {
        let mut plans = MEDIUM;
        if rows == 17 {
            plans[1].roof = &MEDIUM[1].roof[1..];
        }
        plans
    } else {
        SMALL
    }
}

pub(super) const LARGE: [Plan; 5] = [
    // The arch is a clear cyan rectangle even when the lamp is dark.
    Plan {
        roof: &[
            "        LLL  ",
            "       LMLLL ",
            "      LLLLLLL",
            "         lLL ",
            "lllqqqq rrrl ",
            "l nqPPqrrrrrl",
            "l  qPPqlEpoll",
            "l *qPPqlDpppl",
        ],
        cliff: &[
            "ggggggggggggg",
            "VdcdssdbdmdsV",
            " smsvvbbbscsV",
            " csbvscscsm  ",
            "  vssbcsvs   ",
        ],
        root: &[
            "  cbbsvsbs   ",
            "  ssvscxvc   ",
            "   bccxs     ",
            "    bxs      ",
            "     vs      ",
            "     c       ",
        ],
    },
    Plan {
        roof: &[
            "    t    ",
            "   uuu   ",
            "  uuuuu  ",
            "   GoG   ",
            "  _____  ",
            "   wow   ",
            "   uuu   ",
            "   www   ",
            "  wwEww L",
            " *uwDwuLM",
        ],
        cliff: &["ggggggggg", "mdsdsddmV", "sbbscbss ", " csbcbs  "],
        root: &[
            " ccvbcs  ",
            "  sxscb  ",
            "  bsxs   ",
            "   ssx   ",
            "    v    ",
        ],
    },
    Plan {
        roof: &[
            "        lUU",
            " lRR    l  ",
            "blb    blb ",
            "bbb b bbbb ",
            "bobbbbbbob ",
            "bbbvEEvbbb ",
            "bbbtDDtbbb*",
        ],
        cliff: &["ggggggggggg", "VmsdmdcddmV", "Vcsbvsscbs ", "  sbcccvs  "],
        root: &["  vccsbbs  ", "   cbvxc   ", "    sxv    ", "    bb     "],
    },
    STORE,
    WORKSHOP,
];

pub(super) const MEDIUM: [Plan; 5] = [
    Plan {
        roof: &[
            "     LLL", "    LMLL", "llqqqq l", "lnqPPqrr", "l qPPqlo", "l*qPPqlp",
        ],
        cliff: &["gggggggg", "dmdscdmV", "vsbcssc ", " scbbs  "],
        root: &[" ccvbs  ", "  csxv  ", "  bxv   ", "   c    "],
    },
    Plan {
        roof: &[
            "  t  ", " uuu ", " GoG ", "_____", " wow ", " uuu ", " wEw ", "*wDwL",
        ],
        cliff: &["ggggg", "vdmsV", " scs "],
        root: &[" svc ", " xcb ", "  x  ", "  s  "],
    },
    Plan {
        roof: &["    lU", "lR  l ", "bb  bb", "bobbbb", "bbEEob", "btDDtb"],
        cliff: &["gggggg", "Vmdscm", " cbbs "],
        root: &[" svcs ", "  bxv ", "  x   "],
    },
    STORE_SMALL,
    WORKSHOP_SMALL,
];

pub(super) const SMALL: [Plan; 5] = [
    Plan {
        roof: &["   LL", "qqqLL", "qPq l", "qPqnl"],
        cliff: &["ggggg", "vdsdV", " scs "],
        root: &[" cbx ", "  x  ", "  s  "],
    },
    Plan {
        roof: &[" u ", "GoG", "___", " w ", "wD*"],
        cliff: &["ggg", "cbs"],
        root: &["vsb", " x ", " c "],
    },
    Plan {
        roof: &["lR  ", "b  b", "bobb", "bDtb"],
        cliff: &["gggg", "Vvbs"],
        root: &[" cx ", " b  "],
    },
    Plan {
        roof: &[" rr ", "rrrr", "lool", "lDCl"],
        cliff: &["gggg", " ms "],
        root: &[" sx "],
    },
    Plan {
        roof: &["  b ", " rr ", "rrrr", "lopl", "BDkl"],
        cliff: &["gggg", "msb "],
        root: &[" cx "],
    },
];

const STORE: Plan = Plan {
    roof: &[
        "      rrr  ",
        "lll  rrrrr ",
        "l h rrrrrrr",
        "l n lpoppol",
        "l   lpEEppl",
        "lCCBlpDDppB",
    ],
    cliff: &["ggggggggggg", "VdmdcsdmdsV", " ssbbccsvv ", "  svbcsc   "],
    root: &["  vvcsbs   ", "   bxvc    ", "    sx     "],
};

const WORKSHOP: Plan = Plan {
    roof: &[
        "       b  ",
        "    rr b  ",
        "L  rrrrr  ",
        "LLrrrrrrr ",
        "L lpolpol ",
        "l lpElkpln",
        "lBlpDlpppC",
    ],
    cliff: &["gggggggggg", "VddmsccdmV", " cbsbcsvs ", "  vccbbs  "],
    root: &["  bcbsvs  ", "   sxvb   ", "    xc    "],
};

const STORE_SMALL: Plan = Plan {
    roof: &["   r ", "llrrr", "lnlol", "lClDB"],
    cliff: &["ggggg", "Vdmsb", " cbs "],
    root: &[" xsv ", "  b  "],
};

const WORKSHOP_SMALL: Plan = Plan {
    roof: &["   b ", " rrb ", "rrrrr", "lpopl", "lkDpl"],
    cliff: &["ggggg", "mdsvV", " vbc "],
    root: &[" bxc ", "  c  "],
};
