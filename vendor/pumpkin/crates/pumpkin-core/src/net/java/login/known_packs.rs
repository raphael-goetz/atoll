#[allow(clippy::wildcard_imports)]
use super::*;
use crate::net::java::JavaClient;
use pumpkin_protocol::{
    ClientPacket, CompressionLevel, CompressionThreshold, PacketEncodeError,
    java::packet_encoder::TCPNetworkEncoder,
};

fn network_tags() -> Vec<pumpkin_data::tag::RegistryKey> {
    pumpkin_data::tag::RegistryKey::NETWORK_KEYS
        .iter()
        .copied()
        .filter(|&key| {
            pumpkin_data::tag::get_registry_key_tags(CURRENT_MC_VERSION, key)
                .is_some_and(|map| !map.is_empty())
        })
        .collect()
}

/// One instance's current-version, unencrypted registry and tag frames. The
/// known-packs negotiation, authentication and resource packs stay per client.
pub(crate) struct StaticConfiguration {
    compression: Option<(CompressionThreshold, CompressionLevel)>,
    frames: Box<[u8]>,
}

impl StaticConfiguration {
    pub(crate) fn prepare(server: &Server) -> Result<Self, PacketEncodeError> {
        let network = &server.advanced_config.networking;
        let mut writer = TCPNetworkEncoder::new(tokio::io::sink());
        // Forwarded logins can negotiate per-client compression (P029).
        // Precompute the default uncompressed variant and check each writer.
        if !network.proxy.enabled && network.java.compression.enabled {
            let config = &network.java.compression.info;
            writer.set_compression((config.threshold as usize, config.level));
        }
        let mut frames = Vec::new();
        for reg in &server.datapack_manager.get_all_synced_registries() {
            Self::append(
                &mut writer,
                &mut frames,
                &CRegistryData::new(&reg.registry_id, &reg.registry_entries),
            )?;
        }
        Self::append(&mut writer, &mut frames, &CUpdateTags::new(&network_tags()))?;
        Self::append(&mut writer, &mut frames, &CFinishConfig)?;
        Ok(Self {
            compression: writer.compression(),
            frames: frames.into_boxed_slice(),
        })
    }

    fn append(
        writer: &mut TCPNetworkEncoder<tokio::io::Sink>,
        frames: &mut Vec<u8>,
        packet: &impl ClientPacket,
    ) -> Result<(), PacketEncodeError> {
        let payload = JavaClient::serialize_packet_for_version(packet, CURRENT_MC_VERSION)
            .map_err(|error| PacketEncodeError::Message(error.to_string()))?;
        writer.frame_packet(&payload, frames)
    }
}

impl PendingConnection {
    /// Registries and tags are sent in the 26.3 format; for older clients the multiversion
    /// plugin rewrites them in `JavaConnectionPacketSentEvent`.
    pub async fn handle_known_packs(&mut self, server: &Server) {
        if self.version.load() == CURRENT_MC_VERSION
            && let Some(cache) = server.static_configuration.get()
            && self.network_writer.compression() == cache.compression
        {
            // write_frame encrypts in place. Never share a connection's ciphertext.
            let mut frames = cache.frames.to_vec();
            if self.network_writer.write_frame(&mut frames).await.is_err()
                || self.network_writer.flush().await.is_err()
            {
                self.close();
            }
            return;
        }
        let synced = server.datapack_manager.get_all_synced_registries();
        for reg in &synced {
            self.send_packet_now(&CRegistryData::new(&reg.registry_id, &reg.registry_entries))
                .await;
        }
        let tags = network_tags();
        self.send_packet_now(&CUpdateTags::new(&tags)).await;
        self.send_packet_now(&CFinishConfig).await;
    }
}
