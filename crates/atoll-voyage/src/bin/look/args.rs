//! Compact command-line grammar for picture and contact sheet options.

use super::Result;
use atoll_voyage::Side;
use std::{path::PathBuf, str::FromStr};

pub(super) struct Options<'a> {
    pub(super) sizes: Vec<(i32, i32)>,
    pub(super) at: Vec<f32>,
    pub(super) time: f32,
    pub(super) film: usize,
    pub(super) every: f32,
    pub(super) pointer: Option<(i32, i32)>,
    pub(super) tap: Option<(i32, i32)>,
    pub(super) said: Vec<(&'a str, i32)>,
    pub(super) side: Option<Side>,
    pub(super) calm: bool,
    pub(super) words: bool,
    pub(super) raw: bool,
    pub(super) grey: bool,
    pub(super) scale: Option<usize>,
    pub(super) cols: Option<usize>,
    pub(super) out: PathBuf,
}

impl<'a> Options<'a> {
    pub(super) fn read(args: &'a [String]) -> Result<Self> {
        let mut options = Self {
            sizes: vec![(480, 270)],
            at: vec![0.5],
            time: 0.0,
            film: 1,
            every: 0.12,
            pointer: None,
            tap: None,
            said: Vec::new(),
            side: None,
            calm: false,
            words: false,
            raw: false,
            grey: false,
            scale: None,
            cols: None,
            out: "look.png".into(),
        };
        let mut iter = args.iter().map(String::as_str);
        while let Some(flag) = iter.next() {
            let mut value = || {
                iter.next()
                    .ok_or_else(|| format!("{flag} requires a value"))
            };
            match flag {
                "--size" => options.sizes = value()?.split(',').map(size).collect::<Result<_>>()?,
                "--at" => {
                    options.at = value()?
                        .split(',')
                        .map(|s| number(s, 0.0, 1.0))
                        .collect::<Result<_>>()?
                }
                "--time" => options.time = number(value()?, 0.0, 3600.0)?,
                "--film" => options.film = number(value()?, 1, 96)?,
                "--every" => options.every = number(value()?, 0.0, 60.0)?,
                "--side" => {
                    options.side = Some(match value()? {
                        "left" => Side::Left,
                        "right" => Side::Right,
                        "top" => Side::Top,
                        "bottom" => Side::Bottom,
                        "middle" => Side::Middle,
                        side => return Err(format!("unknown --side {side}").into()),
                    })
                }
                "--say" => {
                    for event in value()?.split(',') {
                        let (name, value) =
                            event.split_once('=').ok_or("expected --say name=number")?;
                        options.said.push((name, value.parse()?));
                    }
                }
                "--pointer" => options.pointer = Some(point(value()?)?),
                "--tap" => options.tap = Some(point(value()?)?),
                "--out" => options.out = value()?.into(),
                "--scale" => options.scale = Some(number(value()?, 1, 32)?),
                "--cols" => options.cols = Some(number(value()?, 1, 96)?),
                "--calm" => options.calm = true,
                "--words" => options.words = true,
                "--raw" => options.raw = true,
                "--grey" | "--gray" => options.grey = true,
                _ => return Err(format!("unknown option {flag} (see look --help)").into()),
            }
        }
        Ok(options)
    }
}

pub(super) fn number<T: FromStr + PartialOrd + std::fmt::Display>(
    s: &str,
    min: T,
    max: T,
) -> Result<T> {
    s.parse()
        .ok()
        .filter(|v| v >= &min && v <= &max)
        .ok_or_else(|| format!("{s:?} must be a number in {min}..={max}").into())
}
pub(super) fn size(s: &str) -> Result<(i32, i32)> {
    if let Some((_, dimensions)) = FRAMES.iter().find(|(name, _)| *name == s) {
        return Ok(*dimensions);
    }
    let (w, h) = s.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
    Ok((number(w, 1, 8192)?, number(h, 1, 8192)?))
}
/// Three framed illustrations in logical canvas pixels.
pub(super) const FRAMES: [(&str, (i32, i32)); 3] = [
    ("hero", (400, 190)),
    ("half", (200, 150)),
    ("small", (130, 110)),
];
fn point(s: &str) -> Result<(i32, i32)> {
    let (x, y) = s.split_once(',').ok_or("expected x,y")?;
    Ok((x.parse()?, y.parse()?))
}
