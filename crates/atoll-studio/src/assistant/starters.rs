//! Suggestions populate the composer only. No page data goes to a provider.
use crate::Route;

pub(super) fn for_page(route: &Route) -> [&'static str; 3] {
    match route {
        Route::Maps { .. } | Route::MapViewer { .. } => [
            "How can I check the spawn points?",
            "What should I compare before publishing a map?",
            "Give me a map playtest checklist.",
        ],
        Route::Games { .. } | Route::Game { .. } => [
            "What should I test before opening a game?",
            "Help me design a short first round.",
            "How can I make teams fair?",
        ],
        Route::Queues { .. }
        | Route::Machines { .. }
        | Route::Groups { .. }
        | Route::Group { .. }
        | Route::Instance { .. } => [
            "How can I check why players are waiting?",
            "How do I restart without interrupting a round?",
            "What can slow down a server?",
        ],
        Route::Players { .. }
        | Route::PlayerStats { .. }
        | Route::Support { .. }
        | Route::Reports { .. }
        | Route::Chat { .. } => [
            "Help me write a welcome message.",
            "What should I check before a mute?",
            "How should I follow up on a report?",
        ],
        Route::Kraken { .. } => [
            "Help me design a starter item.",
            "What should I check before publishing?",
            "Suggest a menu for new players.",
        ],
        Route::Overview { .. } | Route::Insights { .. } => [
            "What should I check before inviting players?",
            "Help me interpret tick speed.",
            "How can I spot a capacity problem?",
        ],
        Route::Operations { .. } | Route::Operation { .. } => [
            "How do I preview a change?",
            "What does a permission control?",
            "How do I check an action that timed out?",
        ],
        Route::IntegrationSettings { .. } => [
            "How do I link Discord?",
            "What should I check when a notification fails?",
            "How do I keep webhook addresses private?",
        ],
        Route::RetentionSettings { .. } => [
            "Which records should I review before shortening retention?",
            "How does a hold affect deletion?",
            "How do I stop recording private messages?",
        ],
        Route::TernSettings { .. } => [
            "How do I choose a token budget?",
            "What does a provider receive?",
            "What can the moderation helper suggest?",
        ],
        Route::NetworkSettings { .. } => [
            "How should I divide memory between networks?",
            "When should I create another network?",
            "How do I give someone access to just one network?",
        ],
        Route::JoiningSettings { .. } => [
            "What does a player see in the server list?",
            "Which picture works well in the server list?",
            "What should the second line say?",
        ],
        Route::AppearanceSettings { .. } => [
            "How do I reduce motion?",
            "How do I change the text size?",
            "Where can I find the keyboard shortcuts?",
        ],
        _ => [
            "How should I choose a staff role?",
            "How can I limit program access?",
            "What should I back up?",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_fit_the_page_and_never_include_its_private_parameters() {
        for (page, subject) in [
            ("/maps", "spawn"),
            ("/settings/integrations", "Discord"),
            ("/settings/retention", "retention"),
            ("/settings/tern", "budget"),
            ("/support?case=private", "report"),
        ] {
            let ideas = for_page(&page.parse::<Route>().unwrap());
            assert!(ideas.iter().any(|text| text.contains(subject)));
            assert!(ideas.iter().all(|text| !text.contains("case=private")));
            assert_ne!(ideas[0], ideas[1]);
            assert_ne!(ideas[0], ideas[2]);
            assert_ne!(ideas[1], ideas[2]);
        }
    }
}
