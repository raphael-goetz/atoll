//! The native list owns membership, names and visibility. Its captions are
//! specific to the viewer, including their language and private bindings.
use super::{
    HudDeliveryError, Huds, Json, Player, PlayerId, TextComponent, Viewer, bedrock, component,
    empty,
};

impl Huds {
    /// Refresh the localized header and footer of each connected viewer.
    /// Returning None clears just these captions. The caller renders without
    /// holding the HUD lock and never receives a list of other players.
    pub fn update_player_lists(
        &self,
        mut render: impl FnMut(PlayerId) -> Option<[Json; 2]>,
    ) -> Result<(), HudDeliveryError> {
        self.update_visible(
            |player| {
                render(player).map(|[header, footer]| Ok([component(header)?, component(footer)?]))
            },
            Viewer::list,
        )
    }
}

impl Viewer {
    pub(super) fn list(&mut self, player: &Player, captions: Option<[TextComponent; 2]>) {
        if self.sent.list == captions {
            return;
        }
        if let Some(client) = player.client.bedrock() {
            bedrock::list(client, player, captions.as_ref(), self.sent.list.is_none());
        } else {
            let blank = [empty(), empty()];
            let [header, footer] = captions.as_ref().unwrap_or(&blank);
            player.set_tab_list_header_footer(header, footer);
        }
        self.sent.list = captions;
    }
}
