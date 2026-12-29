use super::*;

// Floorboards stay in the shadow of the loft even with the roof removed.
const WALNUT: Block = Block::solid([MAGENTA_1, PINK_1, PINK_2, WOOD_2, WOOD_2, PINK_5]);
const OAK: Block = Block::solid([MAGENTA_1, RED_1, WOOD_2, WOOD_2, PINK_5, WOOD_3]);
const VELVET: Block = Block::solid([INDIGO_2, PINK_1, PINK_3, RED_2, RED_4, RED_7]);
const RUG: Block = Block::solid([INDIGO_1, INDIGO_5, BLUE_9, BLUE_11, BLUE_13, BLUE_15]);
const IRON: Block = Block::solid([BLUE_1, INDIGO_1, INDIGO_2, VIOLET_2, INDIGO_2, VIOLET_6]);

struct House {
    x: i32,
    z: i32,
    facing: [i32; 2],
    roof: Block,
    walls: Block,
    shop: Shop,
}

#[derive(Clone, Copy)]
enum Shop {
    Inn,
    Bakery,
    Library,
    Jeweller,
}

pub(super) fn street(g: &mut Grid) {
    for h in [
        House {
            x: 10,
            z: 24,
            facing: [1, 0],
            roof: TILE,
            walls: PLANK,
            shop: Shop::Library,
        },
        House {
            x: 16,
            z: 35,
            facing: [0, 1],
            roof: COPPER,
            walls: CHALK,
            shop: Shop::Inn,
        },
        House {
            x: 35,
            z: 33,
            facing: [0, 1],
            roof: COBALT,
            walls: CHALK,
            shop: Shop::Bakery,
        },
        House {
            x: 38,
            z: 20,
            facing: [-1, 0],
            roof: PEACOCK,
            walls: STONE,
            shop: Shop::Jeweller,
        },
    ] {
        h.build(g);
    }
}

impl House {
    fn world(&self, x: i32, y: i32, z: i32) -> [i32; 3] {
        let [dx, dz] = self.facing;
        [self.x + x * dz + z * dx, y, self.z + z * dz - x * dx]
    }

    fn build(&self, g: &mut Grid) {
        let put = |g: &mut Grid, x, y, z, block| g.set(self.world(x, y, z), block);
        let height = if matches!(self.shop, Shop::Library) {
            21
        } else {
            19
        };
        for x in -4_i32..=4 {
            for z in -4_i32..=4 {
                let edge = x.abs() == 4 || z.abs() == 4;
                put(g, x, 12, z, ROCK);
                let floor = if edge {
                    TIMBER
                } else if x % 2 == 0 {
                    OAK
                } else {
                    WALNUT
                };
                put(g, x, 13, z, floor);
                if !edge {
                    continue;
                }
                for y in 14..=height {
                    let post = x.abs() == 4 && z.abs() == 4;
                    let door = z == 4 && x.abs() <= 1 && y <= 17;
                    let bay = if x.abs() == 4 {
                        matches!(z, -3 | -2 | 1 | 2)
                    } else if z == 4 {
                        x.abs() == 2
                    } else {
                        matches!(x, -3 | -2 | 1 | 2)
                    };
                    let window = (15..=16).contains(&y) && bay;
                    let block = if post || y == height || y == 18 {
                        TIMBER
                    } else if door {
                        if x == 0 && y < 17 { AIR } else { TIMBER }
                    } else if window {
                        WINDOW
                    } else {
                        self.walls
                    };
                    put(g, x, y, z, block);
                    if window && y == 15 {
                        let [a, b] = [x, z].map(|v| if v.abs() == 4 { v + v.signum() } else { v });
                        put(g, a, 14, b, TILE);
                    }
                }
            }
        }
        // Gable, low hipped roof, or a steep mansard above the reading room.
        for x in -5_i32..=5 {
            for z in -5_i32..=5 {
                let ridge = match self.shop {
                    Shop::Library => (4 - x.abs()).max(0) + i32::from(x.abs() < 5),
                    Shop::Bakery => 5 - x.abs().max(z.abs() - 2),
                    Shop::Inn => 5 - x.abs(),
                    Shop::Jeweller => 5 - x.abs().max(z.abs()),
                };
                let y = height + ridge;
                let end = z.abs() == 4;
                if end {
                    for j in height..y {
                        let attic = (j == height + 1 || j == height + 2) && x == 0;
                        put(g, x, j, z, if attic { WINDOW } else { self.walls });
                    }
                }
                put(g, x, y, z, self.roof);
                if ridge > 0 {
                    put(g, x, y - 1, z, self.roof);
                }
                if x.abs() == 5 && z.abs() == 5 {
                    put(g, x, y, z, BRASS);
                }
            }
        }
        if matches!(self.shop, Shop::Inn | Shop::Bakery) {
            for y in height..=height + 5 {
                put(g, -3, y, -2, SLATE);
            }
            put(g, -3, height + 6, -2, TIMBER);
        }
        if matches!(self.shop, Shop::Bakery) {
            for x in -3..=3 {
                for z in [5, 6] {
                    put(g, x, 17, z, if x % 2 == 0 { TILE } else { CHALK });
                }
            }
        }
        if matches!(self.shop, Shop::Inn) {
            put(g, 0, 19, 5, TIMBER);
            put(g, 0, 18, 5, FIRE);
            put(g, 0, 17, 5, BRASS);
        }
        g.lamp(self.world(-3, 16, -1).map(|v| v as f32 + 0.5), 5.);
        g.lamp(self.world(0, 16, 5).map(|v| v as f32 + 0.5), 4.5);
        self.furnish(g);
    }

    fn furnish(&self, g: &mut Grid) {
        let put = |g: &mut Grid, x, y, z, b| g.set(self.world(x, y, z), b);
        // Striped runners, work table, bench and a lamp.
        let carpet = if matches!(self.shop, Shop::Bakery | Shop::Jeweller) {
            VELVET
        } else {
            RUG
        };
        for z in -1..=2 {
            for x in -1..=1 {
                put(g, x, 13, z, if z == -1 || z == 2 { BRASS } else { carpet });
            }
        }
        for x in -3..=-2 {
            for z in -1..=1 {
                put(g, x, 14, z, TIMBER);
            }
        }
        put(g, -3, 15, -1, FIRE);
        put(g, -1, 14, 0, PLANK);
        // Stairs against the side wall to the loft.
        for z in 0..=3 {
            for y in 14..=14 + z {
                let tread = if z % 2 == 0 { PLANK } else { COPPER };
                put(g, 3, y, 2 - z, if y == 14 + z { tread } else { WALNUT });
            }
        }
        match self.shop {
            Shop::Inn => {
                for x in -3..=-2 {
                    for z in 1..=3 {
                        put(g, x, 14, z, if z == 3 { CHALK } else { TILE });
                    }
                }
                // A brass-bound chest. Leave a dark line beneath the lid
                // and a second block of clearance for the lock to read.
                for x in -1..=2 {
                    for z in 2..=3 {
                        put(g, x, 14, z, IRON);
                        put(g, x, 15, z, if x == -1 || x == 2 { BRASS } else { COPPER });
                    }
                }
                put(g, 1, 15, 1, FIRE);
            }
            Shop::Bakery => {
                for z in -3..=-2 {
                    for x in -3..=0 {
                        put(g, x, 14, z, SLATE);
                        put(g, x, 15, z, if z == -2 && x == -2 { FIRE } else { IRON });
                    }
                }
                for z in [0, 1] {
                    put(g, -2, 15, z, BRASS);
                }
            }
            Shop::Library => {
                let books = [TILE, PEACOCK, BRASS, COBALT, COPPER];
                for y in 14..=17 {
                    for x in -3..=2 {
                        put(g, x, y, -3, books[((x + y) % 5) as usize]);
                    }
                }
                put(g, -2, 15, 0, CHALK);
                put(g, -2, 15, 1, CHALK);
            }
            Shop::Jeweller => {
                for x in -3..=2 {
                    put(g, x, 14, -2, TIMBER);
                    put(g, x, 15, -2, if x % 2 == 0 { AMETHYST } else { ICE });
                }
                put(g, -2, 15, 1, BRASS);
            }
        }
    }
}
