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
        _ => [
            "How should I choose a staff role?",
            "How can I limit program access?",
            "What should I back up?",
        ],
    }
}
