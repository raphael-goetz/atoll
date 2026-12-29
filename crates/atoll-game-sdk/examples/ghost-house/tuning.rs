//! One list for the author form, the packed rows and the guest defaults.

type Knob = (&'static str, &'static str, (i32, i32, i32));

macro_rules! tuning {
    ($($row:ident { $($name:ident: $label:literal, $min:literal, $max:literal, $default:literal;)* })*) => {
        pub(super) const ROWS: &[(&str, &[Knob])] = &[
            $((stringify!($row), &[$((stringify!($name), $label, ($min, $max, $default))),*])),*
        ];

        #[derive(Clone, Copy)]
        pub(super) struct Tuning {
            $($(pub(super) $name: u32,)*)*
        }

        impl Tuning {
            pub(super) fn read<'a>(setting: impl Fn(&str) -> Option<&'a str>) -> Self {
                // Named values are convenient in a hand-written manifest.
                // The template packs one string per group to fit the host.
                let value = |key| {
                    for &(row, fields) in ROWS {
                        for (i, &(name, _, (min, max, default))) in fields.iter().enumerate() {
                            if name == key {
                                let token = setting(name).or_else(|| setting(row)?.split_whitespace().nth(i));
                                return token.and_then(|s| s.parse::<i32>().ok()).unwrap_or(default)
                                    .clamp(min, max) as u32;
                            }
                        }
                    }
                    0
                };
                Self { $($($name: value(stringify!($name)),)*)* }
            }
        }
    };
}

impl Tuning {
    /// Seconds without the house after a touch. The full time belongs to one
    /// person. In a group the others would otherwise work undisturbed.
    pub(super) fn absence(&self, living: usize) -> u32 {
        (self.gone_seconds / living.max(1) as u32).max(3)
    }
}

tuning! {
    house_motion {
        drift_speed: "Search speed (tenths of a block/s)", 15, 35, 24;
        chase_speed: "Hunt speed (tenths of a block/s)", 25, 50, 39;
        escape_speed: "Lights-on speed (tenths of a block/s)", 35, 55, 46;
        wall_percent: "Speed inside walls (%)", 20, 100, 50;
        scratch_range: "Wall knocks heard within (blocks)", 1, 16, 10;
        scratch_ticks: "Wall knock interval (ticks)", 16, 60, 20;
        pause_seconds: "Pause at a door (seconds)", 1, 5, 3;
    }
    house_senses {
        run_range: "Hear running (blocks)", 4, 32, 16;
        walk_range: "Hear walking (blocks)", 1, 16, 8;
        turn_range: "Hear keys turning (blocks)", 4, 32, 24;
        see_range: "See players (blocks)", 3, 24, 12;
        lose_seconds: "Keep chasing the last sound (seconds)", 1, 10, 4;
        search_seconds: "Search the last place (seconds)", 2, 20, 8;
        quiet_seconds: "Drift towards a quiet area after (seconds)", 20, 90, 45;
    }
    house_touch {
        touch_range: "Touch reach (tenths of a block)", 6, 15, 10;
        touch_ticks: "Continuous contact needed (ticks)", 3, 20, 8;
        touch_damage: "Touch damage (health points)", 1, 20, 7;
        touch_dark: "Darkness after contact (seconds)", 1, 6, 2;
        gone_seconds: "Disappear after touching (seconds)", 5, 30, 12;
        banish_seconds: "Disappear after a hit (seconds)", 5, 30, 15;
        return_range: "Return at least this far away (blocks)", 12, 32, 24;
        spawn_range: "First appearance distance (blocks)", 12, 24, 12;
        grace_seconds: "Protection at hunt start (seconds)", 10, 30, 10;
        camp_seconds: "Maximum stay at a lock or exit (seconds)", 2, 5, 5;
    }
}
