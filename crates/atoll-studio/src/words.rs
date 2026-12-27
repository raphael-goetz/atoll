//! Shared operator language. Match wire values here, never by replacing
//! substrings in a person's name, an address or a server-provided message.
use atoll_types::ErrorCode;
use atoll_ui::page::Mood;

/// Short labels for the concepts used across pages.
pub fn term(key: &str) -> &str {
    match key {
        "group" | "server group" => "Server",
        "instance" | "replica" => "Copy",
        "scale" => "Change how many",
        "drain" => "Let players finish, then stop",
        "stop" => "Stop now",
        "queue" | "admission" => "Waiting players",
        "roster" => "In the round",
        "reconnect grace" | "reconnect_grace" => "Place kept for a lost connection",
        "deferral" => "Why players are waiting",
        "operation" => "Action",
        "plan" => "What will happen",
        "committed change" | "cursor" => "Latest changes",
        "kraken" | "Kraken CMS" => "Content",
        "schema" => "Type",
        "draft" => "Changed, not published",
        "release" => "Version",
        "consumer" => "Servers that use it",
        "node" => "Machine",
        "control" => "Atoll",
        "principal" => "Person or program",
        _ => key,
    }
}

/// Name the actual thing being edited. Unknown custom types keep their name.
pub fn entry(kind: &str) -> &str {
    match kind.strip_prefix("atoll.").unwrap_or(kind) {
        "item" => "Item",
        "block" => "Block",
        "furniture" => "Furniture",
        "mob" => "Mob",
        "sound" => "Sound",
        "scene" => "Scene",
        "font" => "Font",
        "message" => "Text",
        _ => kind,
    }
}

/// Public name of a server workload.
pub fn kind(value: &str) -> &str {
    match value {
        "lobby" => "Lobby",
        "arena" | "game" => "Game",
        "survival" => "Survival",
        "build" => "Build",
        "dev" | "development" => "Development",
        "limbo" => "Waiting room",
        "proxy" => "Proxy",
        _ => value,
    }
}

/// Named release destination. Preserve custom environments.
pub fn environment(value: &str) -> &str {
    match value {
        "dev" | "development" => "Development",
        "prod" | "production" | "live" => "Live",
        _ => value,
    }
}

/// The ordinal is one-based, assigned by the list that owns the copies.
pub fn copy(server: &str, ordinal: usize) -> String {
    format!("{server} {ordinal}")
}

/// Readiness against the current target.
pub fn running(count: u32, target: u32) -> String {
    format!("{count} of {target} running")
}

/// Fold replaced copies behind this disclosure.
pub fn older(count: usize) -> String {
    let noun = if count == 1 { "server" } else { "servers" };
    format!("{count} older {noun}, stopped")
}

/// State of a single copy, using the API's snake case spelling.
pub fn phase(value: &str) -> (&'static str, Mood) {
    match value {
        "pending" => ("Waiting for a machine", Mood::Idle),
        "assigned" | "preparing" => ("Getting ready", Mood::Idle),
        "starting" => ("Starting", Mood::Idle),
        "ready" => ("Ready, nobody on it", Mood::Good),
        "allocated" | "running" => ("Running", Mood::Good),
        "draining" => ("Emptying", Mood::Attention),
        "saving" => ("Saving", Mood::Idle),
        "stopped" => ("Stopped", Mood::Idle),
        "failed" => ("Failed", Mood::Bad),
        _ => ("Unknown", Mood::Idle),
    }
}

/// Short speed label. Missing or invalid measurements never imply good health.
pub fn speed(tps: f64) -> &'static str {
    if !tps.is_finite() || tps < 0. {
        "No sample"
    } else if tps > 19. {
        "Smooth"
    } else if tps >= 15. {
        "A little slow"
    } else {
        "Slow"
    }
}

/// A specific verb and the resource the person just reviewed.
pub fn action(verb: &str, target: &str) -> String {
    format!("{} {}", verb.trim(), target.trim())
        .trim()
        .to_owned()
}

/// Guidance for every shared API error. Keep the wire code in technical details.
pub fn error(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Unauthorized => "Sign in again to continue.",
        ErrorCode::Forbidden => "Ask an administrator for access.",
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.",
        ErrorCode::NotFound => "This could not be found. Check the link or return to the list.",
        ErrorCode::InvalidInput => "Check the highlighted fields and try again.",
        ErrorCode::Conflict => "This changed while you were working. Reload and review it again.",
        ErrorCode::Unavailable => "Check your connection and try again.",
        ErrorCode::Internal => "Atoll couldn’t finish this action. Try again or check the logs.",
    }
}

/// A non-API capacity limit needs a different remedy from a request limit.
pub fn capacity() -> &'static str {
    "There isn’t enough room. Free up space or add a machine, then try again."
}

/// Event envelopes carry only the operation name and an ordering cursor.
/// Do not invent a time, actor or target for the notification.
pub fn change(operation: &str) -> &'static str {
    match operation {
        "group.create" => "Created a server",
        "group.scale" => "Changed how many servers run",
        "instance.stop" => "Stopped a server",
        "role.create" => "Created a role",
        "role.assign" => "Changed team access",
        "network.create" => "Created a network",
        name if name.starts_with("kraken.") => "Content changed",
        name if name.starts_with("game.") => "A game changed",
        _ => "The network changed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_refer_to_the_selected_thing_and_keep_custom_spelling() {
        assert_eq!(
            action("Restart", &copy("East gate", 2)),
            "Restart East gate 2"
        );
        assert_eq!(running(1, 2), "1 of 2 running");
        assert_eq!(older(1), "1 older server, stopped");
        assert_eq!(older(2), "2 older servers, stopped");
        assert_eq!(kind("arena"), "Game");
        assert_eq!(kind("dev"), "Development");
        assert_eq!(environment("prod"), "Live");
        assert_eq!(environment("Sandbox"), "Sandbox");
        assert_eq!(entry("atoll.item"), "Item");
        assert_eq!(entry("custom.Light"), "custom.Light");
        assert_eq!(term("consumer"), "Servers that use it");
        assert_eq!(term("scale"), "Change how many");
        assert_eq!(term("cursor"), "Latest changes");
        assert_eq!(term("operation"), "Action");
    }

    #[test]
    fn health_and_guidance_do_not_rely_on_colour_or_codes() {
        assert_eq!(phase("ready"), ("Ready, nobody on it", Mood::Good));
        assert_eq!(phase("allocated"), ("Running", Mood::Good));
        assert_eq!(phase("draining"), ("Emptying", Mood::Attention));
        assert_eq!(phase("stopped"), ("Stopped", Mood::Idle));
        assert_eq!(phase("future").0, "Unknown");
        assert_eq!(speed(20.), "Smooth");
        assert_eq!(speed(19.), "A little slow");
        assert_eq!(speed(15.), "A little slow");
        assert_eq!(speed(14.99), "Slow");
        assert_eq!(speed(f64::NAN), "No sample");
        assert!(error(ErrorCode::Unauthorized).contains("Sign in"));
        assert!(capacity().contains("machine"));
    }
}
