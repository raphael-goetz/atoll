//! Decode the packets that show another player's action to a viewer: damage,
//! hurt tilt, worn equipment, entity state, status events and sounds. Test
//! bots use this to prove that a refused action stays invisible.

use pumpkin_data::{
    data_component_impl::IDSetContent,
    effect::StatusEffect,
    entity::EntityType,
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as id},
    particle::Particle,
};
use pumpkin_protocol::{
    java::client::play::{CParticle, CSetEquipment, CSpawnEntity},
    ser::NetworkReadExt,
};

use crate::{
    WireError,
    items::{SlotStack, describe},
    read_varint,
};

/// One effect as a stock client receives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// An update to the daylight clock, independent of server uptime.
    Daylight {
        /// Ticks since the start of the first day.
        ticks: i64,
        /// Whether the sky should remain still.
        frozen: bool,
    },
    /// An update of the shared entity flags alone, including private outlines.
    Flags {
        /// Entity ID within this viewer's world.
        entity_id: i32,
        /// Whether the viewer should draw a glowing outline.
        glowing: bool,
    },
    /// An applied or removed status, as delivered to this client.
    Condition {
        /// Affected entity.
        entity_id: i32,
        /// Namespaced registry ID.
        name: &'static str,
        /// One-based strength and remaining ticks, or none for removal.
        active: Option<(i32, i32)>,
    },
    /// An entity came into view.
    Spawned {
        /// Entity ID within the viewer's world.
        entity_id: i32,
        /// Entity type without its namespace, such as `sheep`.
        kind: &'static str,
    },
    /// The entity took damage.
    Damage {
        /// Entity ID within the viewer's world.
        entity_id: i32,
    },
    /// The entity shows the hurt animation.
    Hurt {
        /// Entity ID within the viewer's world.
        entity_id: i32,
    },
    /// The entity's visible equipment changed.
    Equipment {
        /// Entity ID within the viewer's world.
        entity_id: i32,
        /// Equipment slot (0 main hand, 1 off hand, 2 feet to 5 head) and its
        /// new contents, `None` when emptied.
        slots: Vec<(i8, Option<SlotStack>)>,
    },
    /// Tracked entity state changed, such as the "using an item" flag.
    Data {
        /// Entity ID within the viewer's world.
        entity_id: i32,
    },
    /// A one-shot entity event, such as a breaking tool.
    Status {
        /// Entity ID within the viewer's world.
        entity_id: i32,
        /// Protocol event number.
        status: i8,
    },
    /// Any positioned or entity-bound sound.
    Sound,
    /// A burst of particles.
    Particles {
        /// Registry name without the Minecraft namespace.
        kind: &'static str,
        /// Number requested by the server.
        count: i32,
    },
}

/// Decode a clientbound play packet, including its ID, if it shows an effect.
pub fn decode(packet: &[u8]) -> Result<Option<Effect>, WireError> {
    let mut body = packet;
    let packet_id = PacketId(read_varint(&mut body)?);
    Ok(Some(match packet_id {
        id::SET_TIME => {
            let _age = body.get_i64_be().map_err(WireError::codec)?;
            // Periodic uptime syncs can omit the clocks entirely. The day
            // clock is registry entry zero on the pinned client.
            for _ in 0..read_varint(&mut body)? {
                let clock = read_varint(&mut body)?;
                let ticks = body.get_var_long().map_err(WireError::codec)?.0;
                let _partial = body.get_f32_be().map_err(WireError::codec)?;
                let rate = body.get_f32_be().map_err(WireError::codec)?;
                if clock == 0 {
                    return Ok(Some(Effect::Daylight {
                        ticks,
                        frozen: rate == 0.,
                    }));
                }
            }
            return Ok(None);
        }
        id::ADD_ENTITY => {
            let spawn = CSpawnEntity::read_packet_data(&mut body, &CURRENT_MC_VERSION)
                .map_err(WireError::codec)?;
            let kind = u16::try_from(spawn.r#type.0)
                .ok()
                .and_then(EntityType::from_raw)
                .ok_or_else(|| WireError::codec("unknown entity type"))?;
            Effect::Spawned {
                entity_id: spawn.entity_id.0,
                kind: kind.resource_name,
            }
        }
        id::DAMAGE_EVENT => Effect::Damage {
            entity_id: read_varint(&mut body)?,
        },
        id::HURT_ANIMATION => Effect::Hurt {
            entity_id: read_varint(&mut body)?,
        },
        id::SET_EQUIPMENT => {
            let equipment = crate::decode::<CSetEquipment>(packet)?;
            Effect::Equipment {
                entity_id: equipment.entity_id.0,
                slots: equipment
                    .equipment
                    .into_iter()
                    .map(|(slot, stack)| (slot, describe(&stack.to_stack())))
                    .collect(),
            }
        }
        id::SET_ENTITY_DATA => {
            let entity_id = read_varint(&mut body)?;
            // Metadata index zero, byte serializer, value, end marker.
            if let [0, 0, flags, 255] = body {
                Effect::Flags {
                    entity_id,
                    glowing: flags & 64 != 0,
                }
            } else {
                Effect::Data { entity_id }
            }
        }
        id::UPDATE_MOB_EFFECT | id::REMOVE_MOB_EFFECT => {
            let entity_id = read_varint(&mut body)?;
            let Some(status) = u16::try_from(read_varint(&mut body)?)
                .ok()
                .and_then(StatusEffect::from_id)
            else {
                return Ok(None);
            };
            let active = if packet_id == id::UPDATE_MOB_EFFECT {
                let level = read_varint(&mut body)?.saturating_add(1);
                let duration = read_varint(&mut body)?;
                body.get_i8().map_err(WireError::codec)?;
                Some((level, duration))
            } else {
                None
            };
            Effect::Condition {
                entity_id,
                name: status.minecraft_name,
                active,
            }
        }
        id::ENTITY_EVENT => Effect::Status {
            entity_id: body.get_i32_be().map_err(WireError::codec)?,
            status: body.get_i8().map_err(WireError::codec)?,
        },
        id::SOUND | id::SOUND_ENTITY => Effect::Sound,
        id::LEVEL_PARTICLES => {
            let burst = crate::decode::<CParticle<'_>>(packet)?;
            let kind = u16::try_from(burst.particle_id.0)
                .ok()
                .and_then(Particle::from_id)
                .ok_or(WireError::Invalid("unknown particle type"))?;
            Effect::Particles {
                kind: kind.to_name(),
                count: burst.particle_count,
            }
        }
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::client::play::{CDamageEvent, CEntityStatus, CHurtAnimation},
    };

    use super::*;

    #[test]
    fn a_frozen_sky_is_independent_of_uptime() -> Result<(), WireError> {
        use pumpkin_protocol::java::client::play::CUpdateTime;
        let night = CUpdateTime::new(73, 18000, false);
        assert_eq!(
            decode(&crate::encode(&night)?)?,
            Some(Effect::Daylight {
                ticks: 18000,
                frozen: true
            })
        );
        let other = CUpdateTime::new_clock(74, 1, 6000, 0., 1.);
        assert_eq!(decode(&crate::encode(&other)?)?, None);
        Ok(())
    }

    #[test]
    fn reports_private_flags_and_status_lifetimes() -> Result<(), WireError> {
        use pumpkin_protocol::java::client::play::{
            CRemoveMobEffect, CSetEntityMetadata, CUpdateMobEffect,
        };
        let flags = CSetEntityMetadata::new(77.into(), Box::new([0, 0, 66, 255]));
        assert_eq!(
            decode(&crate::encode(&flags)?)?,
            Some(Effect::Flags {
                entity_id: 77,
                glowing: true
            })
        );
        let speed = i32::from(StatusEffect::SPEED.id);
        let add = CUpdateMobEffect::new(77.into(), speed.into(), 1.into(), 40.into(), 0);
        let remove = CRemoveMobEffect::new(77.into(), speed.into());
        for (packet, active) in [
            (crate::encode(&add)?, Some((2, 40))),
            (crate::encode(&remove)?, None),
        ] {
            assert_eq!(
                decode(&packet)?,
                Some(Effect::Condition {
                    entity_id: 77,
                    name: "minecraft:speed",
                    active
                })
            );
        }
        Ok(())
    }

    #[test]
    fn identifies_a_particle_burst() -> Result<(), WireError> {
        use pumpkin_util::math::vector3::Vector3;

        let burst = CParticle::new(
            false,
            true,
            Vector3::new(0.5, 65.0, 0.5),
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            7,
            i32::from(Particle::Flame.to_id()).into(),
            &[],
        );
        let bytes = crate::encode(&burst)?;
        assert_eq!(
            decode(&bytes)?,
            Some(Effect::Particles {
                kind: "flame",
                count: 7
            })
        );
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        Ok(())
    }

    #[test]
    fn effects_name_the_entity_and_its_equipment() -> Result<(), WireError> {
        let damage = CDamageEvent::new(300.into(), 1.into(), None, None, None);
        assert_eq!(
            decode(&crate::encode(&damage)?)?,
            Some(Effect::Damage { entity_id: 300 })
        );
        let hurt = CHurtAnimation::new(301.into(), 90.0);
        assert_eq!(
            decode(&crate::encode(&hurt)?)?,
            Some(Effect::Hurt { entity_id: 301 })
        );
        let status = CEntityStatus::new(302, 47);
        assert_eq!(
            decode(&crate::encode(&status)?)?,
            Some(Effect::Status {
                entity_id: 302,
                status: 47
            })
        );
        let helmet = ItemStack::new(1, &Item::IRON_HELMET);
        let worn = CSetEquipment::new(
            303.into(),
            vec![
                (5, ItemStackSerializer::from(helmet.clone())),
                (0, ItemStackSerializer::from(ItemStack::EMPTY.clone())),
            ],
        );
        assert_eq!(
            decode(&crate::encode(&worn)?)?,
            Some(Effect::Equipment {
                entity_id: 303,
                slots: vec![(5, describe(&helmet)), (0, None)]
            })
        );
        assert_eq!(decode(&[5, 1])?, None, "a block action receipt");
        Ok(())
    }
}
