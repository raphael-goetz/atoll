//! Keep the names and mixer channels this match can stop on one connection.
//! A stock client has no individual handle for a playing vanilla sample.

use std::collections::VecDeque;

use atoll_content::{Key, PlaybackId, SoundChannel, SoundCommand, SoundOrigin};
use atoll_types::{PlayerId, play::Category};
use pumpkin_core::entity::player::Player;

use crate::{Sounds, sounds::deliver};

const MAX_VOICES: usize = 64;

fn mixer(category: Category) -> SoundChannel {
    match category {
        Category::Master => SoundChannel::Master,
        Category::Music => SoundChannel::Music,
        Category::Record => SoundChannel::Records,
        Category::Weather => SoundChannel::Weather,
        Category::Block => SoundChannel::Blocks,
        Category::Hostile => SoundChannel::Hostile,
        Category::Neutral => SoundChannel::Neutral,
        Category::Player => SoundChannel::Players,
        Category::Ambient => SoundChannel::Ambient,
        Category::Voice => SoundChannel::Voice,
    }
}

pub(super) fn key(name: &str) -> Option<Key> {
    if name.contains(':') {
        name.parse().ok()
    } else {
        Key::try_from(format!("minecraft:{name}")).ok()
    }
}

struct Voice {
    until: Option<u64>,
    event: Key,
    channel: SoundChannel,
    playback: Option<PlaybackId>,
}

#[derive(Default)]
pub(super) struct Audio(VecDeque<Voice>);

pub(super) struct Clip {
    pub(super) event: Key,
    pub(super) channel: Category,
    pub(super) at: Option<[f64; 3]>,
    pub(super) volume: f32,
    pub(super) pitch: f32,
}

impl Audio {
    pub(super) fn play(&mut self, player: &Player, sounds: Option<&Sounds>, clip: &Clip) -> bool {
        let channel = mixer(clip.channel);
        let origin = clip.at.map_or(SoundOrigin::Follow, SoundOrigin::At);
        let event = &clip.event;
        let playback = if event.namespace() == "minecraft" && crate::game_sound(event.path()) {
            deliver(
                player,
                &SoundCommand::Play {
                    viewer: PlayerId(player.gameprofile.id),
                    event: event.clone(),
                    channel,
                    origin,
                    volume: clip.volume,
                    pitch: clip.pitch,
                    seed: rand::random(),
                },
            );
            None
        } else {
            let Some(id) = sounds.and_then(|sounds| {
                sounds.play_in_match(player, event, channel, origin, clip.volume, clip.pitch)
            }) else {
                return false;
            };
            Some(id)
        };

        // A repeated vanilla sound needs just one stop. A fresh released
        // playback on this pair means the old one already ended.
        self.0
            .retain(|voice| &voice.event != event || voice.channel != channel);
        if self.0.len() == MAX_VOICES
            && let Some(old) = self.0.pop_front()
        {
            Self::release(player, sounds, [old]);
        }
        self.0.push_back(Voice {
            until: None,
            event: event.clone(),
            channel,
            playback,
        });
        true
    }

    pub(super) fn end_round(&mut self, until: u64) {
        for voice in &mut self.0 {
            voice.until.get_or_insert(until);
        }
    }

    pub(super) fn tick(&mut self, player: &Player, sounds: Option<&Sounds>, now: u64) {
        // Replaying the same pair replaces it at the back. A prior round's
        // deadline can never stop a cue from the next one.
        let expired = self
            .0
            .iter()
            .take_while(|v| v.until.is_some_and(|t| t <= now))
            .count();
        if expired != 0 {
            Self::release(player, sounds, self.0.drain(..expired));
        }
    }

    pub(super) fn stop_count(&self, event: Option<&Key>, channel: Option<Category>) -> usize {
        let channel = channel.map(mixer);
        self.0
            .iter()
            .filter(|voice| {
                event.is_none_or(|key| key == &voice.event)
                    && channel.is_none_or(|c| c == voice.channel)
            })
            .count()
    }

    pub(super) fn stop(
        &mut self,
        player: &Player,
        sounds: Option<&Sounds>,
        event: Option<&Key>,
        channel: Option<Category>,
    ) {
        let channel = channel.map(mixer);
        let (ended, kept) = self.0.drain(..).partition::<VecDeque<_>, _>(|voice| {
            event.is_none_or(|key| key == &voice.event)
                && channel.is_none_or(|c| c == voice.channel)
        });
        self.0 = kept;
        Self::release(player, sounds, ended);
    }

    fn release(player: &Player, sounds: Option<&Sounds>, voices: impl IntoIterator<Item = Voice>) {
        let mut ids = Vec::new();
        for voice in voices {
            if let Some(id) = voice.playback {
                ids.push(id);
            } else if crate::scenes::connected(player) {
                deliver(
                    player,
                    &SoundCommand::Stop {
                        viewer: PlayerId(player.gameprofile.id),
                        event: voice.event,
                        channel: voice.channel,
                    },
                );
            }
        }
        if !ids.is_empty()
            && let Some(sounds) = sounds
        {
            sounds.end_owned_audio(player, ids);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_vanilla_names_and_channel_names_match_the_client() {
        let bell = key("block.note_block.bell");
        assert!(bell.is_some());
        assert_eq!(bell, key("minecraft:block.note_block.bell"));
        assert_ne!(bell, key("port:block.note_block.bell"));
        assert!(key("../bad").is_none());
        assert_eq!(mixer(Category::Block).name(), "blocks");
        assert_eq!(mixer(Category::Player).name(), "players");
        assert_eq!(mixer(Category::Record).name(), "records");
    }
}
