#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_player_loaded(player: &Player) {
        if let Some(client) = player.client.java() {
            client.ever_loaded.store(true, Ordering::Relaxed);
        }
        player.set_client_loaded(true);
    }
}
