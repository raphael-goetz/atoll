//! Map settings hold whole places separated by semicolons. A long group
//! continues in the next numbered row, for example lamp, lamp.2, lamp.3.

use atoll_game_sdk::{Ctx, MatchInfo, Vec3};

#[derive(Clone, Copy, Default)]
pub(super) struct Bounds(Option<[i32; 6]>);

impl Bounds {
    fn read(info: &MatchInfo) -> Result<Self, String> {
        let Some(row) = info.setting("bounds") else {
            return Ok(Self::default());
        };
        let bad = || "Check the playable area of this map.".to_owned();
        let mut fields = row.split_whitespace();
        let mut limits = [0; 6];
        for value in &mut limits {
            *value = fields.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
        }
        if fields.next().is_some() || (0..3).any(|axis| limits[axis] > limits[axis + 3]) {
            return Err(bad());
        }
        Ok(Self(Some(limits)))
    }

    pub(super) fn contains(self, at: Vec3) -> bool {
        (-64.0..320.0).contains(&at.y)
            && self.0.is_none_or(|limits| {
                [at.x, at.y, at.z].iter().enumerate().all(|(i, v)| {
                    (f64::from(limits[i])..=f64::from(limits[i + 3])).contains(&v.floor())
                })
            })
    }
}

#[derive(Clone, Default)]
pub(super) struct Sounds {
    pub(super) outside: Vec<Vec3>,
    pub(super) upstairs: Vec<Vec3>,
    pub(super) cellar: Vec<Vec3>,
}

#[derive(Default)]
pub(super) struct Manor {
    pub(super) bounds: Bounds,
    pub(super) ghosts: Vec<Vec3>,
    pub(super) haunted: Vec<Vec3>,
    pub(super) locks: Vec<Vec3>,
    pub(super) faces: Vec<(Vec3, [f64; 2])>,
    pub(super) candles: Vec<Vec3>,
    pub(super) lamps: Vec<Vec3>,
    pub(super) lamp_states: Vec<String>,
    pub(super) doors: Vec<Vec3>,
    pub(super) sounds: Sounds,
}

impl Manor {
    pub(super) fn read(ctx: &Ctx) -> Result<Self, String> {
        Self::parse(ctx.info())
    }

    fn parse(info: &MatchInfo) -> Result<Self, String> {
        let mut map = Self {
            bounds: Bounds::read(info)?,
            ..Self::default()
        };
        for (key, min, max, points) in [
            ("ghost", 3, 12, &mut map.ghosts),
            ("haunted", 4, 16, &mut map.haunted),
            ("lock", 12, 32, &mut map.locks),
            ("lamp", 1, 160, &mut map.lamps),
            ("candle", 0, 24, &mut map.candles),
            ("door", 0, 24, &mut map.doors),
            ("sound_outside", 0, 8, &mut map.sounds.outside),
            ("sound_upstairs", 0, 8, &mut map.sounds.upstairs),
            ("sound_cellar", 0, 8, &mut map.sounds.cellar),
        ] {
            let bad = || format!("Check the {key} places on this map.");
            let rows = info
                .setting(key)
                .into_iter()
                .chain((2..).map_while(|n| info.setting(&format!("{key}.{n}"))));
            for place in rows.flat_map(|row| row.split(';')) {
                let mut fields = place.split_whitespace();
                let mut axis = || fields.next()?.parse::<f64>().ok();
                let [x, y, z] = [
                    axis().ok_or_else(bad)?,
                    axis().ok_or_else(bad)?,
                    axis().ok_or_else(bad)?,
                ];
                if !(x.abs() <= 29_999_984.0
                    && z.abs() <= 29_999_984.0
                    && (-64.0..320.0).contains(&y))
                {
                    return Err(bad());
                }
                let at = if matches!(key, "lock" | "lamp" | "candle" | "door") {
                    Vec3 {
                        x: x.floor() + 0.5,
                        y: y.floor() + 0.5,
                        z: z.floor() + 0.5,
                    }
                } else {
                    Vec3 { x, y, z }
                };
                match (key, fields.next()) {
                    ("lock", face) => map.faces.push((
                        at,
                        match face {
                            Some("N") => [0., -1.],
                            Some("S") => [0., 1.],
                            Some("W") => [-1., 0.],
                            Some("E") => [1., 0.],
                            _ => return Err(bad()),
                        },
                    )),
                    ("lamp", state) => map.lamp_states.push(
                        state
                            .unwrap_or("minecraft:redstone_lamp[lit=true]")
                            .to_owned(),
                    ),
                    (_, Some(_)) => return Err(bad()),
                    _ => {}
                }
                if fields.next().is_some() || points.contains(&at) {
                    return Err(bad());
                }
                points.push(at);
            }
            if !(min..=max).contains(&points.len()) {
                return Err(format!("Use {min} to {max} {key} places."));
            }
        }
        Ok(map)
    }

    pub(super) fn face(&self, lock: Vec3) -> Option<[f64; 2]> {
        self.faces
            .iter()
            .find(|(pos, _)| *pos == lock)
            .map(|(_, face)| *face)
    }
}

pub(super) fn distance2(a: Vec3, b: Vec3) -> f64 {
    (a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_game_sdk::Setting;

    #[test]
    fn numbered_rows_keep_the_direction_and_on_state_of_each_block() {
        let mut info = MatchInfo {
            match_id: 1,
            game: "house".into(),
            version: "1".into(),
            seed: 1,
            settings: vec![],
        };
        let mut row = |key: &str, value: String| {
            info.settings.push(Setting {
                key: key.into(),
                value,
            })
        };
        row("ghost", "1 5 0;2 5 0;3 5 0".into());
        row("haunted", "1 5 20;2 5 20;3 5 20;4 5 20".into());
        row(
            "lock",
            (0..31)
                .map(|x| format!("{x} 6 2 W"))
                .collect::<Vec<_>>()
                .join(";"),
        );
        row("lock.2", "31 6 2 E".into());
        row(
            "lamp",
            (0..80)
                .map(|x| format!("{x} 10 5"))
                .collect::<Vec<_>>()
                .join(";"),
        );
        row(
            "lamp.2",
            (0..79)
                .map(|x| format!("{x} 10 9"))
                .collect::<Vec<_>>()
                .join(";"),
        );
        row("lamp.3", "230 10 9 minecraft:sea_lantern".into());
        let map = Manor::parse(&info).unwrap();
        assert_eq!(map.face(map.locks[31]), Some([1., 0.]));
        assert_eq!(map.lamps.len(), 160);
        assert_eq!(map.lamp_states[0], "minecraft:redstone_lamp[lit=true]");
        assert_eq!(map.lamps[159].x, 230.5);
        assert_eq!(map.lamp_states[159], "minecraft:sea_lantern");
    }
}
