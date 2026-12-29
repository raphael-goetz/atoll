//! Map settings are lists of points. Fixtures name blocks, all other
//! positions are already centred on the tile where a player can stand.

use atoll_game_sdk::{Ctx, Vec3};

#[derive(Clone, Default)]
pub(super) struct Sounds {
    pub(super) outside: Vec<Vec3>,
    pub(super) upstairs: Vec<Vec3>,
    pub(super) cellar: Vec<Vec3>,
}

pub(super) struct Manor {
    pub(super) ghosts: Vec<Vec3>,
    pub(super) haunted: Vec<Vec3>,
    pub(super) keys: Vec<Vec3>,
    pub(super) locks: Vec<Vec3>,
    pub(super) faces: Vec<(Vec3, [f64; 2])>,
    pub(super) exits: Vec<Vec3>,
    pub(super) candles: Vec<Vec3>,
    pub(super) lamps: Vec<Vec3>,
    pub(super) doors: Vec<Vec3>,
    pub(super) sounds: Sounds,
}

fn points(ctx: &Ctx, key: &str, minimum: usize, fixture: bool) -> Result<Vec<Vec3>, String> {
    read_points(ctx, key, minimum, fixture, &mut Vec::new())
}

fn read_points(
    ctx: &Ctx,
    key: &str,
    minimum: usize,
    fixture: bool,
    faces: &mut Vec<(Vec3, [f64; 2])>,
) -> Result<Vec<Vec3>, String> {
    let bad = || format!("Check {key} places. Use x y z separated by a semicolon.");
    let mut list = Vec::new();
    for raw in ctx
        .setting(key)
        .unwrap_or_default()
        .split(';')
        .filter(|s| !s.is_empty())
    {
        let mut fields = raw.split_whitespace();
        let mut axis = || fields.next()?.parse::<f64>().ok().filter(|n| n.is_finite());
        let (x, y, z) = (
            axis().ok_or_else(bad)?,
            axis().ok_or_else(bad)?,
            axis().ok_or_else(bad)?,
        );
        let face = match (key, fields.next()) {
            (_, None) => None, // Older maps supplied only the plate centre.
            ("lock", Some("N")) => Some([0., -1.]),
            ("lock", Some("S")) => Some([0., 1.]),
            ("lock", Some("W")) => Some([-1., 0.]),
            ("lock", Some("E")) => Some([1., 0.]),
            _ => return Err(bad()),
        };
        if fields.next().is_some()
            || x.abs() > 100.0
            || z.abs() > 100.0
            || !(1.0..=200.0).contains(&y)
        {
            return Err(bad());
        }
        let at = if fixture {
            Vec3 {
                x: x.floor() + 0.5,
                y: y.floor() + 0.5,
                z: z.floor() + 0.5,
            }
        } else {
            Vec3 { x, y, z }
        };
        if !list.contains(&at) {
            list.push(at);
            if let Some(face) = face {
                faces.push((at, face));
            }
        }
    }
    if list.len() < minimum {
        return Err(format!(
            "The manor needs at least {minimum} distinct {key} places."
        ));
    }
    Ok(list)
}

impl Manor {
    pub(super) fn read(ctx: &Ctx) -> Result<Self, String> {
        let mut faces = Vec::new();
        Ok(Self {
            ghosts: points(ctx, "ghost", 3, false)?,
            haunted: points(ctx, "haunted", 12, false)?,
            keys: points(ctx, "key", 15, false)?,
            locks: read_points(ctx, "lock", 4, true, &mut faces)?,
            faces,
            exits: points(ctx, "exit", 2, false)?,
            candles: points(ctx, "candle", 0, true)?,
            lamps: points(ctx, "lamp", 0, true)?,
            doors: points(ctx, "door", 0, true)?,
            sounds: Sounds {
                outside: points(ctx, "sound", 0, false)?,
                upstairs: points(ctx, "sound_upstairs", 0, false)?,
                cellar: points(ctx, "sound_cellar", 0, false)?,
            },
        })
    }

    pub(super) fn face(&self, plate: Vec3) -> Option<[f64; 2]> {
        self.faces
            .iter()
            .find(|(pos, _)| *pos == plate)
            .map(|(_, face)| *face)
    }

    pub(super) fn at_exit(&self, p: Vec3) -> bool {
        self.exits.iter().any(|e| {
            (p.x - e.x).abs() <= 1.5
                && (-0.5..1.5).contains(&(p.z - e.z))
                && (-0.5..2.0).contains(&(p.y - e.y))
        })
    }
}

pub(super) fn distance2(a: Vec3, b: Vec3) -> f64 {
    (a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)
}
