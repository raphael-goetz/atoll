//! PlayerAuthInput for a mouse and keyboard player.

use std::{sync::PoisonError, time::Duration};

use super::{Bot, Error, Result, WritePacket, eyes};
use tokio::time::sleep;

const TICK: Duration = Duration::from_millis(50);
const HANDLED_TELEPORT: i32 = 37;
const VERTICAL_COLLISION: i32 = 50;
const JUMP_DOWN: i32 = 3;
const START_JUMPING: i32 = 31;
const GRAVITY: f32 = -0.0784;

fn valid([x, y, z]: [f64; 3]) -> bool {
    x.abs() <= 3.0e7 && y.abs() <= 2.0e7 && z.abs() <= 3.0e7
}

struct Input {
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    delta: [f32; 3],
    flags: Vec<i32>,
}

impl Input {
    fn ground(position: [f64; 3], yaw: f32, pitch: f32) -> Self {
        Self {
            position,
            yaw,
            pitch,
            delta: [0., GRAVITY, 0.],
            flags: vec![VERTICAL_COLLISION],
        }
    }

    fn encode(&self, tick: u64) -> Vec<u8> {
        self.encode_with_use(tick, None)
    }

    fn encode_with_use(&self, tick: u64, hand: Option<&super::State>) -> Vec<u8> {
        let mut packet = Vec::with_capacity(96);
        let (sin_yaw, cos_yaw) = self.yaw.to_radians().sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.to_radians().sin_cos();
        let [dx, _, dz] = self.delta;
        // Project world motion onto the two axes of the player's view.
        let mut flags = self.flags.clone();
        let mut axes = [0_u8; 8];
        if dx != 0.0 || dz != 0.0 {
            let length = dx.hypot(dz);
            let left = (dx * cos_yaw + dz * sin_yaw) / length;
            let forward = (dz * cos_yaw - dx * sin_yaw) / length;
            axes[..4].copy_from_slice(&left.to_le_bytes());
            axes[4..].copy_from_slice(&forward.to_le_bytes());
            if left.abs() > 0.38 {
                flags.push(if left > 0.0 { 12 } else { 13 });
            }
            if forward.abs() > 0.38 {
                flags.push(if forward > 0.0 { 10 } else { 11 });
            }
        }
        packet.extend(self.pitch.to_le_bytes());
        packet.extend(self.yaw.to_le_bytes());
        packet.vec3(eyes(self.position));
        packet.extend(axes);
        packet.extend(self.yaw.to_le_bytes());
        packet.var(flags.len() as u32);
        for flag in flags {
            packet.signed(flag);
        }
        packet.extend([1, 0, 2]); // Mouse, normal play, crosshair (signed 1).
        packet.extend(self.pitch.to_le_bytes());
        packet.extend(self.yaw.to_le_bytes());
        packet.long(tick);
        packet.vec3(self.delta);
        packet.push(u8::from(hand.is_some()));
        if let Some(state) = hand {
            packet.extend([0; 3]); // No legacy request, slots or actions.
            packet.signed(1); // Use in air.
            packet.push(1); // Player input.
            packet.extend([0; 4]); // No target or face.
            packet.signed(i32::from(state.selected));
            // Embedded transactions omit the standalone hand selector.
            packet.extend(state.held(state.selected));
            packet.vec3(eyes(state.position));
            packet.vec3([0.; 3]);
            packet.extend([0; 3]); // Block, prediction and cooldown.
        }
        packet.extend([0; 4]); // No stack request, mining or mount.
        packet.extend(axes);
        packet.vec3([-sin_yaw * cos_pitch, -sin_pitch, cos_yaw * cos_pitch]);
        packet.extend(axes);
        packet
    }
}

pub(in super::super) fn teleport_ack(
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    tick: u64,
) -> Vec<u8> {
    let mut input = Input::ground(position, yaw, pitch);
    input.flags.push(HANDLED_TELEPORT);
    input.encode(tick)
}

impl Bot {
    /// Tap the selected item in the air as part of a movement tick.
    pub async fn tap_in_input(&self) -> Result<()> {
        let packet = {
            let state = self.state();
            Input::ground(state.position, state.yaw, state.pitch)
                .encode_with_use(self.next_tick(), Some(&state))
        };
        self.send(144, packet).await
    }

    fn facing(&self) -> (f32, f32) {
        let state = self.state();
        (state.yaw, state.pitch)
    }

    async fn movement(&self, from: [f64; 3], input: Input) -> Result<()> {
        if !valid(input.position) || !input.yaw.is_finite() || !input.pitch.is_finite() {
            return Err(Error::Invalid("invalid movement or rotation"));
        }
        if self.position() != from {
            return Err(Error::MovementInterrupted);
        }
        self.send(144, input.encode(self.next_tick())).await?;
        // Never overwrite a correction that arrived during the send.
        let mut state = self.shared.write().unwrap_or_else(PoisonError::into_inner);
        if state.position != from {
            return Err(Error::MovementInterrupted);
        }
        state.position = input.position;
        state.yaw = input.yaw;
        state.pitch = input.pitch;
        Ok(())
    }

    /// Turn to the given yaw and pitch, in degrees.
    pub async fn look(&mut self, yaw: f32, pitch: f32) -> Result<()> {
        let position = self.position();
        self.movement(position, Input::ground(position, yaw, pitch))
            .await
    }

    /// Send one tick at an absolute position in feet coordinates.
    pub async fn step(
        &mut self,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<()> {
        self.step_from(self.position(), position, yaw, pitch, on_ground)
            .await
    }

    /// Send a planned step while the bot remains at the planned starting point.
    pub async fn step_from(
        &self,
        from: [f64; 3],
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<()> {
        let mut input = Input::ground(position, yaw, pitch);
        input.delta[0] = (position[0] - from[0]) as f32;
        input.delta[2] = (position[2] - from[2]) as f32;
        if !on_ground {
            input.flags.clear();
            input.delta[1] = (position[1] - from[1]) as f32;
        }
        self.movement(from, input).await
    }

    /// Walk straight to a point at up to a quarter block per client tick.
    /// A redirect from the server ends the walk.
    pub async fn move_to(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        let start = self.position();
        let target = [x, y, z];
        let steps = crate::test_player::walk_steps(start, target)
            .ok_or(Error::Invalid("movement target out of bounds"))?;
        let mut from = start;
        for to in steps {
            sleep(TICK).await;
            let (yaw, pitch) = self.facing();
            self.step_from(from, to, yaw, pitch, true).await?;
            from = to;
        }
        Ok(())
    }

    /// Jump in place on level ground, with normal gravity and no ceiling.
    pub async fn jump(&mut self) -> Result<()> {
        let start = self.position();
        let mut from = start;
        let mut speed = 0.42;
        let mut height = 0.0_f64;
        loop {
            sleep(TICK).await;
            height += speed;
            speed = (speed - 0.08) * 0.98;
            let (yaw, pitch) = self.facing();
            if height <= 0.0 {
                return self.step_from(from, start, yaw, pitch, true).await;
            }
            let to = [start[0], start[1] + height, start[2]];
            let flags = if start == from {
                vec![JUMP_DOWN, START_JUMPING]
            } else {
                Vec::new()
            };
            self.movement(
                from,
                Input {
                    position: to,
                    yaw,
                    pitch,
                    delta: [0., speed as f32, 0.],
                    flags,
                },
            )
            .await?;
            from = to;
        }
    }

    /// Report one airborne step down by the specified distance.
    pub async fn fall_by(&self, blocks: f64) -> Result<()> {
        let from = self.position();
        let (yaw, pitch) = self.facing();
        self.step_from(
            from,
            [from[0], from[1] - blocks, from[2]],
            yaw,
            pitch,
            false,
        )
        .await
    }

    /// Start or stop sprinting.
    pub async fn sprint(&self, start: bool) -> Result<()> {
        let from = self.position();
        let (yaw, pitch) = self.facing();
        let mut input = Input::ground(from, yaw, pitch);
        input.flags.push(if start { 25 } else { 26 });
        self.movement(from, input).await
    }

    /// Report one tick of movement keys using the Java bot's key bit order.
    pub async fn input(&self, flags: i8) -> Result<()> {
        let from = self.position();
        let (yaw, pitch) = self.facing();
        let mut input = Input::ground(from, yaw, pitch);
        for (bit, flag) in [10, 11, 12, 13, JUMP_DOWN, 27, 4].into_iter().enumerate() {
            if flags & (1 << bit) != 0 {
                input.flags.push(flag);
            }
        }
        if flags & (1 << 5) == 0 {
            input.flags.push(28); // StopSneaking
        }
        self.movement(from, input).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teleport_ack_uses_eyes_and_a_signed_flag_list() {
        let packet = teleport_ack([3., 72., -4.], 0., 0., 139);
        assert_eq!(&packet[12..16], &73.62_f32.to_le_bytes());
        assert_eq!(&packet[32..38], &[2, 100, 74, 1, 0, 2]);
        assert_eq!(&packet[46..48], &[139, 1]);
        assert_eq!(&packet[52..56], &GRAVITY.to_le_bytes());
        assert_eq!(&packet[60..65], &[0; 5]);
        assert_eq!(packet.len(), 93);
    }

    #[test]
    fn forward_input_tracks_the_view_direction() {
        let mut input = Input::ground([0.; 3], 90., 0.);
        input.delta[0] = -0.2;
        let packet = input.encode(1);
        assert_eq!(&packet[24..28], &1_f32.to_le_bytes());
        assert_eq!(&packet[32..35], &[2, 100, 20]);
    }
}
