//! Java can expand a burst locally. Bedrock needs one event per sample.
//! Both editions include the two endpoints when drawing a line.

use pumpkin_core::entity::player::Player;
use pumpkin_data::particle::Particle;
use pumpkin_protocol::{
    VarInt, bedrock::client::level_event::CLevelEvent, java::client::play::CParticle,
};
use pumpkin_util::math::vector3::Vector3;

pub(super) struct Dust {
    pub(super) start: [f64; 3],
    pub(super) end: Option<[f64; 3]>,
    pub(super) count: u16,
    pub(super) spread: f32,
    pub(super) color: u32,
}

impl Dust {
    pub(super) fn cost(&self, player: &Player) -> usize {
        if self.end.is_some() || player.client.bedrock().is_some() {
            usize::from(self.count)
        } else {
            1
        }
    }

    fn samples(&self) -> impl Iterator<Item = (Vector3<f64>, i32)> + '_ {
        let count = self.count;
        let end = self.end.unwrap_or(self.start);
        let steps = if self.end.is_some() { count } else { 1 };
        let size = if self.end.is_some() {
            1
        } else {
            i32::from(count)
        };
        (0..steps).map(move |i| {
            let t = f64::from(i) / f64::from(steps.saturating_sub(1).max(1));
            let [x, y, z] = [0, 1, 2].map(|a| self.start[a] + (end[a] - self.start[a]) * t);
            (Vector3::new(x, y, z), size)
        })
    }

    pub(super) fn show(&self, player: &Player) {
        if let Some(client) = player.client.bedrock() {
            // LevelEvent carries one ARGB dust sample. Only Java expands
            // the count and applies the spread on the client.
            let jitter = || (rand::random::<f32>() * 2. - 1.) * self.spread;
            for (p, size) in self.samples() {
                for _ in 0..size {
                    client.try_enqueue_client_packet(&CLevelEvent {
                        event_id: VarInt(0x4000 | 33),
                        position: Vector3::new(
                            p.x as f32 + jitter(),
                            p.y as f32 + jitter(),
                            p.z as f32 + jitter(),
                        ),
                        data: VarInt((0xff00_0000 | self.color) as i32),
                    });
                }
            }
            return;
        }
        let mut data = [0; 8];
        data[..4].copy_from_slice(&self.color.to_be_bytes());
        data[4..].copy_from_slice(&1.0_f32.to_be_bytes());
        let offset = Vector3::new(self.spread, self.spread, self.spread);
        for (pos, size) in self.samples() {
            if !crate::scenes::connected(player) {
                break;
            }
            player.try_send_client_packet(&CParticle::new(
                false,
                false,
                pos,
                offset,
                0.,
                size,
                VarInt(i32::from(Particle::Dust.to_id())),
                &data,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_count_is_total_and_one_sample_stays_finite() {
        let mut dust = Dust {
            start: [1., 3., 6.],
            end: Some([5., 7., 2.]),
            count: 3,
            spread: 0.,
            color: 0xabcdef,
        };
        let first = Vector3::new(1., 3., 6.);
        assert_eq!(
            dust.samples().collect::<Vec<_>>(),
            [
                (first, 1),
                (Vector3::new(3., 5., 4.), 1),
                (Vector3::new(5., 7., 2.), 1)
            ]
        );
        dust.count = 1;
        assert_eq!(dust.samples().collect::<Vec<_>>(), [(first, 1)]);
        dust.end = None;
        dust.count = 12;
        assert_eq!(dust.samples().collect::<Vec<_>>(), [(first, 12)]);
    }
}
