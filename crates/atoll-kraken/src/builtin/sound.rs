use atoll_content::{ContentId, Sound, SoundEmitter};
use atoll_store::Storage;
use serde::Deserialize;
use serde_json::Value;

use super::content;
use crate::{Dependency, Kraken, Result, schema::field_error};

pub(super) fn dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let sound = Sound::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the sound schema"))?;
    content::dependencies(id, sound.analyze())
}

pub(super) fn emitter_dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let emitter = SoundEmitter::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the placed sound schema"))?;
    content::dependencies(id, emitter.analyze())
}

impl<S: Storage> Kraken<S> {
    /// Install the sound and placed sound schemas atomically. Safe to repeat
    /// on startup. Build pack inputs with [Self::hud_content].
    pub fn register_sounds(&self) -> Result<()> {
        self.install_schemas(
            &[super::sound_schema(), super::sound_emitter_schema()],
            true,
        )
    }
}
