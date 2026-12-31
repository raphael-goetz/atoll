//! Play packets addressed only to the viewer. Fades borrow the title surface
//! for their duration and reveal the most recent text beneath them.

use std::sync::PoisonError;

use atoll_content::{Fade, ParticleCue, RichText, SCENE_FADE_FONT, SCENE_FADE_GLYPH};
use pumpkin_core::entity::player::Player;
use pumpkin_data::particle::Particle;
use pumpkin_protocol::{VarInt, java::client::play::CParticle};
use pumpkin_util::{math::vector3::Vector3, text::TextComponent};
use serde_json::json;
use uuid::Uuid;

use super::{SceneContent, SceneError, camera::absolute};

pub(super) fn particle(cue: &ParticleCue) -> Result<(Particle, &'static [u8]), SceneError> {
    let kind = cue
        .particle
        .as_str()
        .strip_prefix("minecraft:")
        .and_then(Particle::from_name)
        .ok_or(SceneError::Invalid("unknown particle"))?;
    let data = kind.default_options().ok_or(SceneError::Invalid(
        "this particle needs additional options",
    ))?;
    Ok((kind, data))
}

pub(super) fn burst(
    player: &Player,
    origin: [f64; 3],
    cue: &ParticleCue,
) -> Result<(), SceneError> {
    let (kind, data) = particle(cue)?;
    if player.client.bedrock().is_some() {
        // Java particle options have no general Bedrock representation.
        // An unsupported decoration must not cancel the camera or later cues.
        return Ok(());
    }
    let packet = CParticle::new(
        false,
        false,
        absolute(origin, cue.position)?,
        Vector3::default(),
        0.,
        cue.count as i32,
        VarInt(i32::from(kind.to_id())),
        data,
    );
    if player
        .client
        .java()
        .is_some_and(|java| java.try_send_packet(&packet))
    {
        Ok(())
    } else {
        Err(SceneError::Delivery)
    }
}

pub(super) fn text(content: &SceneContent, spans: &RichText) -> Result<TextComponent, SceneError> {
    let mut runs = Vec::with_capacity(spans.len());
    for span in spans {
        let mut run = json!({"bold":span.bold,"italic":span.italic});
        if let Some(text) = &span.text {
            run["text"] = json!(text);
        } else {
            run["translate"] = json!(span.translate);
        }
        if let Some(color) = &span.color {
            run["color"] = json!(color);
        }
        if let Some(font) = &span.font {
            let resource = content
                .fonts
                .get(font)
                .ok_or(SceneError::Invalid("missing title font"))?;
            run["font"] = json!(resource);
        }
        runs.push(run);
    }
    serde_json::from_value(json!({"text":"","extra":runs}))
        .map_err(|_| SceneError::Invalid("invalid title"))
}

#[derive(Default)]
pub(super) struct Title {
    native_fade: bool,
    claimed: bool,
    visible: bool,
    text: Option<TextComponent>,
    fade_until: Option<u64>,
}

impl Title {
    fn send(&mut self, player: &Player, owner: Uuid, timing: [i32; 3], line: &TextComponent) {
        let mut current = player
            .title_owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.claimed && *current != Some(owner) {
            // A HUD or command took over during the scene. Do not reclaim it.
            return;
        }
        self.claimed = true;
        self.visible = true;
        *current = Some(owner);
        crate::hud::write_card(player, timing, line, &TextComponent::text(""));
    }

    pub(super) fn show(
        &mut self,
        player: &Player,
        owner: Uuid,
        content: &SceneContent,
        spans: &RichText,
    ) -> Result<(), SceneError> {
        let line = text(content, spans)?;
        if self.fade_until.is_none() {
            self.send(player, owner, [0, i32::MAX / 4, 0], &line);
        }
        self.text = Some(line);
        Ok(())
    }

    pub(super) fn fade(
        &mut self,
        player: &Player,
        owner: Uuid,
        now: u64,
        fade: Fade,
    ) -> Result<(), SceneError> {
        let timing = [fade.fade_in_ticks, fade.stay_ticks, fade.fade_out_ticks];
        if let Some(client) = player.client.bedrock() {
            let packet = atoll_wire::bedrock::world::camera::fade(timing)
                .map_err(|_| SceneError::Delivery)?;
            if !client.try_enqueue_packet_data(packet.into()) {
                return Err(SceneError::Delivery);
            }
            self.native_fade = true;
            return Ok(());
        }
        self.fade_until = Some(now + timing.into_iter().map(u64::from).sum::<u64>());
        let line = serde_json::from_value(json!({
            "text": SCENE_FADE_GLYPH, "font": SCENE_FADE_FONT, "color":"black"
        }))
        .map_err(|_| SceneError::Invalid("invalid fade glyph"))?;
        self.send(player, owner, timing.map(|ticks| ticks as i32), &line);
        Ok(())
    }

    pub(super) fn expire(
        &mut self,
        player: &Player,
        owner: Uuid,
        content: &SceneContent,
        now: u64,
    ) {
        if self.fade_until.is_some_and(|end| now >= end) {
            self.fade_until = None;
            if let Some(line) = self.text.clone() {
                self.send(player, owner, [0, i32::MAX / 4, 0], &line);
            } else if std::mem::take(&mut self.visible) {
                // Keep watching ownership between fades. A title issued in
                // this gap must win over the next cue as well.
                crate::hud::restore_title(content.huds.as_ref(), player, owner, true);
            }
        }
    }

    pub(super) fn release(&mut self, player: &Player, owner: Uuid, content: &SceneContent) {
        if std::mem::take(&mut self.native_fade)
            && let Some(client) = player.client.bedrock()
            && let Ok(packet) = atoll_wire::bedrock::world::camera::fade([0, 0, 0])
        {
            client.try_enqueue_packet_data(packet.into());
        }
        if !std::mem::take(&mut self.claimed) {
            return;
        }
        if self.visible && super::connected(player) {
            crate::hud::restore_title(content.huds.as_ref(), player, owner, false);
        } else {
            let mut current = player
                .title_owner
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if *current == Some(owner) {
                *current = None;
            }
        }
    }
}
