use super::*;

pub(super) fn coast(g: &mut Grid) {
    for z in 2..48 {
        for x in 2..48 {
            let dx: i32 = x - 24;
            let dz: i32 = z - 24;
            let (a, b) = (dx.abs().max(dz.abs()), dx.abs().min(dz.abs()));
            let radius = (a + (b / 4) * 2) as f32;
            // The broad facets belong to whole buttresses, rather than
            // speckling individual stones across the cliff face.
            let seam = ((x / 3) * 13 + (z / 3) * 17 + (x / 2) * (z / 3)) % 7;
            let rim = 21. + (seam / 3) as f32;
            if radius > rim {
                continue;
            }
            let bottom = ((radius / rim).powi(2) * 9.) as i32 + seam / 2;
            for y in bottom..=13 {
                let stone = match y {
                    13 if (dx.abs() < 2 && z < 22)
                        || (dz.abs() < 2 && x > 14 && x < 36)
                        || (z > 13 && (x == 29 || x == 30)) =>
                    {
                        PLANK
                    }
                    13 if radius > 19. && seam < 2 => LEAVES,
                    13 => GRASS,
                    12 if seam % 2 == 0 => LEAVES,
                    12 => TIMBER,
                    10..=11 if seam > 3 => SLATE,
                    _ if y == bottom && seam == 2 => SLATE,
                    _ => ROCK,
                };
                g.set([x, y, z], stone);
            }
            if bottom > 7 && seam == 4 && (x + z) % 4 == 0 {
                fill(
                    g,
                    [x, bottom - 3, z],
                    [1, 3, 1],
                    LEAVES.hanging((bottom + 1) as u8),
                );
            }
        }
    }
}

pub(super) fn cavern(g: &mut Grid) {
    // A natural tunnel leading from the cliff mouth to the geode,
    // with an underground pool visible from above on a deep cut.
    for z in 10..44 {
        for x in 9..36 {
            let distance = ((x - 22_i32).pow(2) + (z - 24_i32).pow(2)) as f32;
            let tunnel = (x - 17_i32).abs();
            if distance > 108. && !(z > 25 && tunnel <= 4) {
                continue;
            }
            let roof = if z > 31 { 11 - tunnel / 2 } else { 10 };
            let floor = if z > 31 { 6 } else { 5 };
            for y in floor..=roof {
                let p = [x, y, z];
                if y == floor && g.get([x, 13, z]) != AIR {
                    g.set(p, if distance < 52. { WATER } else { ROCK });
                } else {
                    g.set(p, AIR);
                }
            }
        }
    }
    for (x, z, h) in [
        (14, 36, 3),
        (16, 35, 4),
        (20, 37, 3),
        (19, 36, 2),
        (18, 24, 4),
        (24, 17, 3),
        (26, 29, 4),
        (29, 22, 3),
        (15, 19, 3),
    ] {
        let y = if z > 31 { 7 } else { 6 };
        for i in 0..h {
            g.set([x, y + i, z], if (x + z) % 2 == 0 { ICE } else { AMETHYST });
        }
        g.set([x + 1, y, z], AMETHYST);
        g.lamp([x as f32 + 0.5, (y + h) as f32, z as f32 + 0.5], 5.);
    }
}

pub(super) fn river(g: &mut Grid) {
    fill(g, [22, 12, 19], [7, 1, 7], ROCK);
    fill(g, [22, 13, 19], [7, 1, 7], WATER);
    for z in 20..=46 {
        let centre = match z {
            20..=25 => 25,
            26..=30 => 24,
            31..=34 => 25,
            _ => 26,
        };
        let radius = if z > 37 { 3 } else { 2 };
        for x in centre - radius..=centre + radius {
            if g.get([x, 13, z]) != AIR || z > 42 {
                g.set([x, 13, z], WATER);
                g.set([x, 12, z], ROCK);
            }
        }
    }
    for x in 23..=29 {
        let depth = match x {
            23 | 29 => 5,
            24 | 27 => 11,
            _ => 13,
        };
        fill(g, [x, 14 - depth, 46], [1, depth - 1, 1], WATER.hanging(14));
        if depth >= 11 {
            g.set([x, 14 - depth, 47], ICE.hanging(14));
        }
    }
    // A humpback timber footbridge over the narrowest reach.
    for x in 21..=28 {
        let y = if (23..=26).contains(&x) { 15 } else { 14 };
        fill(g, [x, y, 27], [1, 1, 3], PLANK);
        for z in [27, 29] {
            let post = x == 21 || x == 28;
            let high = if post { 3 } else { 1 };
            fill(g, [x, y + 1, z], [1, high, 1], TIMBER);
            if post {
                g.set([x, y + 4, z], WINDOW);
            }
        }
    }
}

pub(super) fn pier(g: &mut Grid) {
    for z in 38..=47 {
        fill(
            g,
            [30, 13, z],
            [4, 1, 1],
            if z % 3 == 0 { TIMBER } else { PLANK },
        );
        for x in 30..=37 {
            if z > 40 {
                g.set([x, 11, z], WATER);
            }
        }
        if z % 4 == 3 {
            for x in [30, 33] {
                fill(g, [x, 10, z], [1, 5, 1], TIMBER);
                g.set([x, 15, z], BRASS);
            }
        }
    }
    // Little skiff at the end of the pier, cream sail and red pennant.
    fill(g, [35, 12, 41], [3, 1, 7], PLANK);
    for z in [40, 48] {
        g.set([36, 13, z], COPPER);
    }
    for x in [35, 37] {
        fill(g, [x, 13, 41], [1, 1, 7], COPPER);
    }
    fill(g, [36, 13, 44], [1, 7, 1], TIMBER);
    for y in 15..=18 {
        fill(g, [36, y, 45], [1, 1, 19 - y], CHALK);
    }
    fill(g, [36, 19, 42], [1, 1, 2], TILE);
}
