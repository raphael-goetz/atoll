//! Resolve the final dispatch channel before forwarding a player command.

use std::collections::BTreeMap;

use atoll_moderation::policy;
use atoll_types::moderation::Check;

fn base(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or_default()
}

fn builtin(name: &str, argument: Option<&str>) -> Check {
    let channel = match name {
        "say" | "me" | "tellraw" => Some("public"),
        "dm" | "whisper" => Some("direct"),
        "teammsg" | "tm" => Some("team"),
        "partychat" | "pc" => Some("party"),
        "clanchat" | "cc" => Some("clan"),
        "party" | "clan" if argument.is_some_and(|arg| arg.eq_ignore_ascii_case("chat")) => {
            Some(name)
        }
        _ => None,
    };
    // The moderation policy owns the standard direct and reply aliases.
    policy::command(name, channel)
}

/// Require canonical aliases and channel keys. An operator cannot accidentally
/// redirect a built-in chat command past its original channel's restrictions.
pub(crate) fn valid_channels(channels: &BTreeMap<String, String>) -> bool {
    channels.iter().all(|(alias, channel)| {
        let name = base(alias);
        alias.len() <= 64
            && alias.split(':').all(|part| !part.is_empty())
            && alias
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.:-".contains(&b))
            && !matches!(name, "help" | "execute" | "return")
            && matches!(
                builtin(name, Some("chat")),
                Check::Command { channel: None }
            )
            && channel.len() <= 64
            && channel.starts_with(|c: char| c.is_ascii_lowercase())
            && channel
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.:/-".contains(&b))
    })
}

fn resolve(verb: &str, argument: Option<&str>, channels: &BTreeMap<String, String>) -> Check {
    let name = base(verb);
    let action = builtin(name, argument);
    if matches!(action, Check::Command { channel: None })
        && let Some(channel) = channels.get(verb).or_else(|| channels.get(name))
    {
        return policy::command(verb, Some(channel));
    }
    action
}

pub(crate) fn check(command: &str, channels: &BTreeMap<String, String>) -> Check {
    // Never grant the confinement exception to a plugin namespace, wrapper
    // or a command that merely includes the word "help".
    if matches!(command.trim(), "help" | "/help") {
        return Check::Help;
    }
    let mut words = command.split_whitespace().peekable();
    let verb = words
        .next()
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_ascii_lowercase();
    if !matches!(base(&verb), "execute" | "return") {
        return resolve(&verb, words.peek().copied(), channels);
    }

    // Pumpkin redirects "run" back to the dispatcher root. An argument (for
    // example a score holder) can also be named "run". Check every possible
    // target in a single bounded pass, without recursion on untrusted input.
    let mut channel = None;
    let mut after_run = false;
    while let Some(word) = words.next() {
        if after_run {
            let nested = word.trim_start_matches('/').to_ascii_lowercase();
            if let Check::Command {
                channel: Some(found),
            } = resolve(&nested, words.peek().copied(), channels)
            {
                if channel.as_ref().is_some_and(|previous| previous != &found) {
                    // A missing canonical channel is incomplete and always
                    // denied by policy::evaluate. Never guess between routes.
                    return policy::command(&verb, Some(""));
                }
                channel = Some(found);
            }
        }
        after_run = word.eq_ignore_ascii_case("run");
    }
    Check::Command { channel }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{Timestamp, moderation::CheckContext, players::PlayerRef};

    fn route(channel: &str) -> Check {
        Check::Command {
            channel: Some(channel.into()),
        }
    }

    #[test]
    fn standard_commands_and_namespaced_aliases_resolve_to_the_final_channel() {
        for (command, channel) in [
            ("msg player text", "direct"),
            ("/tell player text", "direct"),
            ("minecraft:W player text", "direct"),
            ("r text", "direct"),
            ("reply text", "direct"),
            ("//me action", "public"),
            ("say text", "public"),
            ("tellraw @a text", "public"),
            ("tm text", "team"),
            ("teammsg text", "team"),
            ("pc text", "party"),
            ("/party chat text", "party"),
            ("/clan chat text", "clan"),
            ("clanchat text", "clan"),
        ] {
            assert_eq!(
                check(command, &BTreeMap::new()),
                route(channel),
                "{command}"
            );
        }
    }

    #[test]
    fn aliases_cannot_shadow_builtins_or_create_a_help_exception() {
        let channels = BTreeMap::from([
            ("auction".into(), "market".into()),
            ("events:auction".into(), "events/trade".into()),
        ]);
        assert!(valid_channels(&channels));
        assert_eq!(check("/AUCTION text", &channels), route("market"));
        assert_eq!(check("shop:auction text", &channels), route("market"));
        assert_eq!(
            check("events:auction text", &channels),
            route("events/trade")
        );
        for alias in [
            "",
            "/sale",
            "SALE",
            "events:",
            "help",
            "msg",
            "minecraft:w",
            "execute",
        ] {
            assert!(!valid_channels(&BTreeMap::from([(
                alias.into(),
                "market".into()
            )])));
        }
        assert!(!valid_channels(&BTreeMap::from([(
            "auction".into(),
            "Bad key".into()
        )])));
        for command in ["help", "/help"] {
            assert_eq!(check(command, &channels), Check::Help);
        }
        for command in [
            "support",
            "custom:help",
            "execute run help",
            "return run help",
            "party leave",
            "server lobby",
        ] {
            assert_eq!(check(command, &channels), Check::Command { channel: None });
        }
    }

    #[test]
    fn a_mute_of_every_chat_stops_all_chat_commands_and_no_others() {
        use atoll_types::moderation::{
            EVERY_CHANNEL, Explanation, Restriction, SanctionId, SanctionKind, SanctionScope,
        };
        let channels = BTreeMap::from([("auction".into(), "market".into())]);
        let player = PlayerRef::generate();
        let now = Timestamp::now();
        let mute = Restriction {
            id: SanctionId::generate(),
            subject: player,
            address: None,
            address_exemptions: Default::default(),
            scope: SanctionScope::Network,
            kind: SanctionKind::Mute {
                channels: [EVERY_CHANNEL.into()].into(),
            },
            starts_at: now,
            expires_at: None,
            explanation: Explanation::plain("Muted"),
        };
        let allowed = |command: &str| {
            let context = CheckContext::new(player, check(command, &channels));
            policy::evaluate([&mute], &context, now).allowed
        };
        for command in [
            "say text",
            "msg player text",
            "r text",
            "tm text",
            "pc text",
            "clan chat text",
            "auction text",
            "execute run auction text",
        ] {
            assert!(!allowed(command), "{command}");
        }
        for command in ["help", "support", "appeal", "party leave", "server lobby"] {
            assert!(allowed(command), "{command}");
        }
    }

    #[test]
    fn wrappers_cannot_hide_a_message_behind_an_argument_or_another_command() {
        let channels = BTreeMap::from([("auction".into(), "market".into())]);
        assert_eq!(
            check("execute as run run w player text", &channels),
            route("direct")
        );
        assert_eq!(
            check(
                "return run minecraft:execute if entity @s run auction text",
                &channels
            ),
            route("market")
        );
        let action = check("execute run msg player run say text", &channels);
        let context = CheckContext::new(PlayerRef::generate(), action);
        let decision = policy::evaluate([], &context, Timestamp::now());
        assert!(decision.incomplete);
        assert!(!decision.allowed);
    }
}
