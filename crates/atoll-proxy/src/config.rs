use serde::{Deserialize, Deserializer, de::Error};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
};

use crate::ProxyError;

/// Standalone listener and client transport settings.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyConfig {
    /// Optional public Bedrock endpoint. Omitted by default.
    pub bedrock: Option<crate::BedrockConfig>,
    /// Listen on loopback by default. Port zero requests an ephemeral port.
    #[serde(deserialize_with = "address")]
    pub listen: SocketAddr,
    /// Verify public clients via Mojang. Offline mode is loopback-only.
    pub online_mode: bool,
    /// Plain server list message.
    pub motd: String,
    /// Displayed maximum, independent of capacity and connection limits.
    pub max_players: u32,
    /// Client zlib threshold in bytes, or -1 to disable compression.
    pub compression_threshold: i32,
    /// Ask compatible Atoll backends for the same threshold using signed v4 forwarding.
    pub backend_compression: bool,
    /// Single deadline from accept until the player stands in the first world.
    pub login_timeout_ms: u64,
    /// Maximum concurrent TCP sessions, including status and pending login.
    pub max_connections: usize,
    /// UTF-8 shared key file read once by the standalone binary.
    pub secret_file: PathBuf,
    /// Use legacy RSA key packets on a private loopback compatibility listener.
    /// Stock clients on the pinned version require the default X25519 exchange.
    pub rsa_compatibility: bool,
    /// Authenticated accounts allowed to use the proxy's /server and /send commands.
    pub switch_staff: Vec<uuid::Uuid>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            bedrock: None,
            listen: (Ipv4Addr::LOCALHOST, 25565).into(),
            online_mode: true,
            motd: "Atoll".into(),
            max_players: 20,
            compression_threshold: 256,
            backend_compression: false,
            login_timeout_ms: 10_000,
            max_connections: 512,
            secret_file: "data/forwarding.secret".into(),
            rsa_compatibility: false,
            switch_staff: Vec::new(),
        }
    }
}

impl ProxyConfig {
    pub(crate) fn validate(&self, listen: SocketAddr) -> Result<(), ProxyError> {
        if (!self.online_mode || self.rsa_compatibility) && !listen.ip().is_loopback() {
            return Err(ProxyError::Config(
                "offline and RSA compatibility listeners require loopback",
            ));
        }
        if self.rsa_compatibility && !self.online_mode {
            return Err(ProxyError::Config("RSA exchange requires online mode"));
        }
        if !(-1..=8_388_608).contains(&self.compression_threshold)
            || !(1..=120_000).contains(&self.login_timeout_ms)
            || !(1..=65_536).contains(&self.max_connections)
            || self.motd.len() > 4096
        {
            return Err(ProxyError::Config(
                "invalid threshold, deadline, connection limit or MOTD",
            ));
        }
        Ok(())
    }
}

pub(crate) fn address<'de, D: Deserializer<'de>>(data: D) -> Result<SocketAddr, D::Error> {
    let value = String::deserialize(data)?;
    if let Some(port) = value.strip_prefix("localhost:") {
        return Ok((
            Ipv4Addr::LOCALHOST,
            port.parse::<u16>().map_err(D::Error::custom)?,
        )
            .into());
    }
    value.parse().map_err(D::Error::custom)
}

pub(crate) fn secret(mut text: String) -> Result<String, ProxyError> {
    let key = text.strip_suffix('\n').unwrap_or(&text);
    let key = key.strip_suffix('\r').unwrap_or(key);
    if !(32..=4096).contains(&key.len()) || key.trim().is_empty() || key.contains(['\n', '\r']) {
        return Err(ProxyError::Config(
            "forwarding requires one key of 32 to 4096 bytes",
        ));
    }
    text.truncate(key.len());
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insecure_modes_are_loopback_only_and_secrets_fail_closed() {
        let any = (Ipv4Addr::UNSPECIFIED, 25565).into();
        let mut settings = ProxyConfig::default();
        assert!(settings.validate(any).is_ok());
        settings.online_mode = false;
        assert!(settings.validate(any).is_err());
        settings.online_mode = true;
        settings.rsa_compatibility = true;
        assert!(settings.validate(any).is_err());
        assert!(settings.validate(settings.listen).is_ok());
        assert!(secret(String::new()).is_err());
        assert!(secret(" ".repeat(32)).is_err());
        assert!(secret("x\n".repeat(32)).is_err());
    }
}
