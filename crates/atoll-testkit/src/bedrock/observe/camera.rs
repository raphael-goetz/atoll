//! Decode the stock free-camera subset used by scene playback.
use super::{Error, Reader, Result, State};

/// A scene camera's current destination.
#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    /// World coordinates.
    pub position: [f32; 3],
    /// Vertical and horizontal angles, in degrees.
    pub rotation: [f32; 2],
    /// Duration of the move in seconds. Zero is a cut.
    pub seconds: f32,
}

impl State {
    pub(super) fn observe_camera(&mut self, id: u32, input: &mut Reader<'_>) -> Result<()> {
        if id == 198 {
            if input.var()? == 1 {
                self.camera_preset = Some((input.string()?, input.string()?));
                input.take(22)?;
            }
            return Ok(());
        }
        if input.bool()? {
            input.take(4)?; // Preset index.
            let seconds = if input.bool()? {
                input.byte()?;
                input.f32()?
            } else {
                0.
            };
            if !input.bool()? {
                return Err(Error::Invalid("missing camera position"));
            }
            let position = input.vec3()?;
            if !input.bool()? {
                return Err(Error::Invalid("missing camera rotation"));
            }
            let rotation = [input.f32()?, input.f32()?];
            self.camera = Some(Camera {
                position,
                rotation,
                seconds,
            });
            input.take(5)?; // Facing, offsets, default, rotation override.
        }
        if input.bool()? && input.bool()? {
            self.camera = None;
        }
        if input.bool()? {
            if input.bool()? {
                let t = [input.f32()?, input.f32()?, input.f32()?];
                self.fade = (t != [0.; 3]).then_some(t);
            }
            if input.bool()? {
                input.vec3()?;
            }
        }
        input.take(6)?;
        Ok(())
    }
}
