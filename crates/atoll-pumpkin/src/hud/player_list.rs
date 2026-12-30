//! The native list owns membership, names and visibility. Its captions are
//! specific to the viewer, including their language and private bindings.
use super::{
    HudDeliveryError, HudError, Huds, Json, Player, PlayerId, TextComponent, Viewer, bedrock, empty,
};

impl Huds {
    /// Refresh the localized header and footer of each connected viewer.
    /// Returning None clears just these captions. The caller renders without
    /// holding the HUD lock and never receives a list of other players.
    pub fn update_player_lists(
        &self,
        mut render: impl FnMut(PlayerId) -> Option<[Json; 2]>,
    ) -> Result<(), HudDeliveryError> {
        let server = self.server()?;
        let mut result = Ok(());
        server.for_each_player(|player| {
            if !crate::scenes::connected(player) {
                return;
            }
            let id = player.gameprofile.id;
            let captions = match render(PlayerId(id)) {
                Some([header, footer]) => {
                    let (Ok(header), Ok(footer)) = (
                        serde_json::from_value(header),
                        serde_json::from_value(footer),
                    ) else {
                        result = Err(HudDeliveryError::Layout(HudError::Values));
                        return;
                    };
                    Some([header, footer])
                }
                None => None,
            };
            let mut viewers = self.viewers();
            if !crate::scenes::connected(player)
                || (captions.is_none() && !viewers.contains_key(&id))
            {
                return;
            }
            viewers.entry(id).or_default().list(player, captions);
        });
        result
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
