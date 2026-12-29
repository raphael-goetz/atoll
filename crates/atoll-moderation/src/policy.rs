//! Final enforcement, shared by authoritative previews and disconnected edges.
//! Supply trusted facts after all mutable handlers have run. Route every chat
//! producer through the same canonical channel check immediately before dispatch.
//! Evaluation reads neither storage nor the clock and never consumes a kick.

use std::{collections::BTreeSet, net::IpAddr};

use atoll_kraken::builtin::{LocalePolicy, Localized, Message, Values};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    moderation::{
        AddressRange, Check, CheckContext, EVERY_CHANNEL, Effect, Explanation, PolicyDecision,
        Restriction, SanctionKind, SanctionScope,
    },
};

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn width(ipv6: bool) -> u8 {
    if ipv6 { 128 } else { 32 }
}

// Only called with a canonical peer and a prefix in 1..=width.
fn selector(key: &[u8; 32], network: NetworkId, peer: IpAddr, prefix: u8) -> AddressRange {
    let ipv6 = peer.is_ipv6();
    let mut hash = blake3::Hasher::new_keyed(key);
    hash.update(b"atoll.moderation.address.v1");
    hash.update(&network.into_ulid().to_bytes());
    hash.update(&[u8::from(ipv6), prefix]);
    let shift = width(ipv6) - prefix;
    match peer {
        IpAddr::V4(ip) => hash.update(&(ip.to_bits() & (u32::MAX << shift)).to_be_bytes()),
        IpAddr::V6(ip) => hash.update(&(ip.to_bits() & (u128::MAX << shift)).to_be_bytes()),
    };
    AddressRange {
        ipv6,
        prefix,
        token: *hash.finalize().as_bytes(),
    }
}

/// Derive a selector at a trusted boundary, then discard the raw address.
/// Supply the CIDR prefix width after canonicalizing mapped IPv4 addresses.
/// Keep the installation key outside the store, stable across all edges.
pub fn address_range(
    key: &[u8; 32],
    network: NetworkId,
    address: IpAddr,
    prefix: u8,
) -> Result<AddressRange, ApiError> {
    let peer = address.to_canonical();
    if !(1..=width(peer.is_ipv6())).contains(&prefix) {
        return Err(invalid("Invalid address prefix length"));
    }
    Ok(selector(key, network, peer, prefix))
}

/// Derive all supported prefix selectors once per verified connection.
/// Never trust a player-supplied set of selectors or a forwarded address
/// without authenticating its source.
pub fn address_tokens(
    key: &[u8; 32],
    network: NetworkId,
    address: IpAddr,
) -> BTreeSet<AddressRange> {
    let peer = address.to_canonical();
    (1..=width(peer.is_ipv6()))
        .map(|prefix| selector(key, network, peer, prefix))
        .collect()
}

/// Whether the trusted host supplied a complete set for one address family.
/// This checks shape only. Derivation from the verified peer is the host's job.
pub fn verified_addresses(context: &CheckContext) -> bool {
    let Some(first) = context.addresses.first() else {
        return false;
    };
    let bits = width(first.ipv6);
    context.addresses.len() == usize::from(bits)
        && context
            .addresses
            .iter()
            .zip(1..=bits)
            .all(|(item, prefix)| item.ipv6 == first.ipv6 && item.prefix == prefix)
}

fn message(explanation: &Explanation) -> Message {
    Message {
        locales: LocalePolicy {
            network_default: explanation.network_default.clone(),
            required: Vec::new(),
            fallbacks: Default::default(),
        },
        placeholders: Default::default(),
        text: Localized {
            translations: explanation.translations.clone(),
            packaged: explanation.packaged.clone(),
        },
    }
}

/// Render just the player-facing text, as on the Java connection.
pub(crate) fn explanation(text: &Explanation, locale: &str) -> String {
    message(text)
        .compile()
        .and_then(|m| m.render(locale, &Values::new()))
        .map_or_else(|_| "Restricted".into(), |text| text.plain)
}

pub(crate) fn channel_valid(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.bytes().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, b'_' | b'.' | b'-' | b':' | b'/')
        })
}

/// Check term structure before publication. Authorization, revision checks and
/// role-specific duration limits belong to the decision transaction.
pub fn validate(restriction: &Restriction) -> Result<(), ApiError> {
    if restriction
        .expires_at
        .is_some_and(|end| end <= restriction.starts_at)
    {
        return Err(invalid("Expiry must follow the start"));
    }
    if restriction
        .address
        .is_some_and(|range| !(1..=width(range.ipv6)).contains(&range.prefix))
    {
        return Err(invalid("Invalid address prefix length"));
    }
    if let SanctionScope::Channel(channel) = &restriction.scope
        && !matches!(&restriction.kind, SanctionKind::Mute { channels }
             if channels.len() == 1 && channels.contains(channel) && channel != EVERY_CHANNEL)
    {
        return Err(invalid(
            "Channel scope requires a mute of exactly that channel",
        ));
    }
    match &restriction.kind {
        SanctionKind::Warn | SanctionKind::Kick { .. }
            if restriction.address.is_some() || restriction.expires_at.is_some() =>
        {
            return Err(invalid("One-shot actions require one player and no expiry"));
        }
        SanctionKind::Mute { channels }
            if channels.is_empty()
                || channels.len() > 64
                || !channels.iter().all(|c| channel_valid(c)) =>
        {
            return Err(invalid("Supply 1 to 64 canonical dispatch channels"));
        }
        SanctionKind::Confine { .. } if restriction.scope != SanctionScope::Network => {
            return Err(invalid("Confinement must apply across all routes"));
        }
        _ => {}
    }
    message(&restriction.explanation)
        .compile()
        .map_err(|_| invalid("Invalid localized player explanation"))?;
    Ok(())
}

/// Resolve a command's final dispatch channel. Pass the channel from the
/// command registry for aliases and custom routes. Use `None` only for known
/// non-chat commands or the standard direct-message commands handled here.
/// Only the separately authorized support route should produce [Check::Help].
pub fn command(name: &str, registered_channel: Option<&str>) -> Check {
    let name = name.split_whitespace().next().unwrap_or_default();
    let name = name
        .trim_start_matches('/')
        .rsplit(':')
        .next()
        .unwrap_or_default();
    let channel = registered_channel.map(str::to_owned).or_else(|| {
        match name.to_ascii_lowercase().as_str() {
            "msg" | "tell" | "w" | "reply" | "r" => Some("direct".into()),
            _ => None,
        }
    });
    Check::Command { channel }
}

fn channel(check: &Check) -> Option<&str> {
    match check {
        Check::Chat { channel }
        | Check::Command {
            channel: Some(channel),
        } => Some(channel),
        _ => None,
    }
}

// None means the effect is irrelevant to this check. A nonblocking effect can
// notify a player or tell the edge about a mute without disconnecting them.
fn blocks(kind: &SanctionKind, context: &CheckContext) -> Option<bool> {
    let live = context.check == Check::Live;
    match kind {
        SanctionKind::Warn => live.then_some(false),
        SanctionKind::Kick { epoch } => (live && context.epoch == Some(*epoch)).then_some(true),
        SanctionKind::Ban => Some(true),
        SanctionKind::Mute { channels } => {
            if live {
                Some(false)
            } else {
                channel(&context.check)
                    .filter(|c| channels.contains(*c) || channels.contains(EVERY_CHANNEL))
                    .map(|_| true)
            }
        }
        SanctionKind::Confine { destination } => match context.check {
            Check::Help => None,
            _ if live || context.check.is_admission() => Some(context.server != Some(*destination)),
            _ => Some(true),
        },
    }
}

fn in_scope(scope: &SanctionScope, context: &CheckContext) -> Option<bool> {
    match scope {
        SanctionScope::Network => Some(true),
        SanctionScope::Group(group) => context.group.map(|id| id == *group),
        SanctionScope::Server(server) => context.server.map(|id| id == *server),
        SanctionScope::Channel(name) => {
            Some(context.check == Check::Live || channel(&context.check) == Some(name))
        }
    }
}

/// Evaluate every unrevoked, unconsumed term in this network at one instant.
/// Omitting a needed group, server or peer cannot turn a denial into an allow.
/// Do not infer the decision from the first effect. A missing fact may deny
/// without disclosing any other player's restriction or message.
pub fn evaluate<'a>(
    restrictions: impl IntoIterator<Item = &'a Restriction>,
    context: &CheckContext,
    now: Timestamp,
) -> PolicyDecision {
    let mut effects = Vec::new();
    let mut incomplete = channel(&context.check).is_some_and(|c| !channel_valid(c));
    let mut complete_peer = None;
    for term in restrictions {
        if term.starts_at > now || term.expires_at.is_some_and(|end| end <= now) {
            continue;
        }
        let Some(blocks) = blocks(&term.kind, context) else {
            continue;
        };
        let scoped = in_scope(&term.scope, context);
        if scoped == Some(false) {
            continue;
        }
        if term.subject != context.subject {
            let Some(selector) = term.address else {
                continue;
            };
            if term.address_exemptions.contains(&context.subject) {
                continue;
            }
            if !*complete_peer.get_or_insert_with(|| verified_addresses(context)) {
                incomplete |= blocks;
                continue;
            }
            if !context.addresses.contains(&selector) {
                continue;
            }
        }
        if scoped.is_none() {
            incomplete |= blocks;
            continue;
        }
        // A corrupt explanation must never turn a denial into an allow.
        let message = explanation(&term.explanation, &context.locale);
        effects.push(Effect {
            id: term.id,
            kind: term.kind.clone(),
            message,
            blocks,
        });
    }
    effects.sort_unstable_by_key(|effect| effect.id);
    PolicyDecision {
        allowed: !incomplete && effects.iter().all(|effect| !effect.blocks),
        incomplete,
        effects,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error,
        net::{Ipv4Addr, Ipv6Addr},
    };

    use atoll_types::{
        GroupId, InstanceId,
        moderation::SanctionId,
        players::{PlayerRef, SessionEpoch},
    };

    use super::*;

    fn term(subject: PlayerRef, kind: SanctionKind, starts_at: Timestamp) -> Restriction {
        Restriction {
            id: SanctionId::generate(),
            subject,
            address: None,
            address_exemptions: BTreeSet::new(),
            scope: SanctionScope::Network,
            kind,
            starts_at,
            expires_at: None,
            explanation: Explanation::plain("Restricted"),
        }
    }

    fn mute(name: &str) -> SanctionKind {
        SanctionKind::Mute {
            channels: BTreeSet::from([name.into()]),
        }
    }

    #[test]
    fn all_routes_check_independent_bans_until_the_exclusive_end() -> Result<(), Box<dyn Error>> {
        let start = "2026-01-01T00:00:00Z".parse()?;
        let end = "2026-01-02T00:00:00Z".parse()?;
        let player = PlayerRef::generate();
        let group = GroupId::generate();
        let mut network_ban = term(player, SanctionKind::Ban, start);
        network_ban.expires_at = Some(end);
        let mut group_ban = term(player, SanctionKind::Ban, start);
        group_ban.scope = SanctionScope::Group(group);
        for check in [
            Check::Login,
            Check::Reconnect,
            Check::QuickJoin,
            Check::Transfer,
            Check::Fallback,
            Check::PartyMove,
            Check::Follow,
            Check::StaffTransfer,
            Check::Live,
        ] {
            let mut context = CheckContext::new(player, check);
            context.group = Some(group);
            let terms = [&network_ban, &group_ban];
            let both = evaluate(terms, &context, start);
            assert!(!both.allowed);
            assert_eq!(both.effects.len(), 2);
            assert_eq!(both, evaluate([&group_ban, &network_ban], &context, start));
            assert_eq!(evaluate(terms, &context, end).effects[0].id, group_ban.id);
            assert!(!evaluate([&network_ban], &context, start).allowed);
            assert!(evaluate([&network_ban], &context, end).allowed);
            context.group = Some(GroupId::generate());
            assert!(evaluate(terms, &context, end).allowed);
            context.group = None;
            let unknown = evaluate(terms, &context, end);
            assert!(!unknown.allowed && unknown.incomplete && unknown.effects.is_empty());
        }
        Ok(())
    }

    #[test]
    fn public_and_private_dispatch_including_aliases_enforce_the_final_channel()
    -> Result<(), Box<dyn Error>> {
        let now = "2026-01-01T00:00:00Z".parse()?;
        let end = "2026-01-02T00:00:00Z".parse()?;
        let player = PlayerRef::generate();
        let mut broad = term(
            player,
            SanctionKind::Mute {
                channels: ["public", "party", "direct", "clan", "game:lobby"]
                    .map(str::to_owned)
                    .into(),
            },
            now,
        );
        broad.expires_at = Some(end);
        let mut local = term(player, mute("direct"), now);
        local.scope = SanctionScope::Channel("direct".into());
        validate(&local)?;
        validate(&broad)?;
        let terms = [&local, &broad];
        for alias in [
            "/msg",
            "/tell",
            "/W",
            "/minecraft:tell",
            "/reply",
            "/r",
            "/alias",
        ] {
            let context = CheckContext::new(
                player,
                command(alias, (alias == "/alias").then_some("direct")),
            );
            let denied = evaluate(terms, &context, now);
            assert!(!denied.allowed);
            assert_eq!(denied.effects.len(), 2);
            assert_eq!(evaluate(terms, &context, end).effects[0].id, local.id);
        }
        for channel in ["public", "party", "clan", "game:lobby"] {
            for check in [
                Check::Chat {
                    channel: channel.into(),
                },
                command("custom", Some(channel)),
            ] {
                let context = CheckContext::new(player, check);
                assert!(!evaluate(terms, &context, now).allowed);
                assert!(evaluate(terms, &context, end).allowed);
            }
        }
        for check in [
            command("spawn", None),
            Check::Login,
            Check::Live,
            Check::Help,
        ] {
            assert!(evaluate(terms, &CheckContext::new(player, check), now).allowed);
        }
        let invalid = CheckContext::new(
            player,
            Check::Chat {
                channel: String::new(),
            },
        );
        assert!(!evaluate(terms, &invalid, now).allowed);
        Ok(())
    }

    #[test]
    fn a_mute_of_every_chat_covers_unknown_channels_and_leaves_help_open()
    -> Result<(), Box<dyn Error>> {
        let now = "2026-01-01T00:00:00Z".parse()?;
        let end = "2026-01-01T00:10:00Z".parse()?;
        let player = PlayerRef::generate();
        let mut every = term(player, mute(EVERY_CHANNEL), now);
        every.expires_at = Some(end);
        validate(&every)?;
        // A mute that was stored before the reserved name keeps its channels.
        let stored = term(player, mute("public"), now);
        for channel in [
            "public",
            "global",
            "direct",
            "party",
            "clan",
            "team",
            "staff",
            "events/trade",
        ] {
            for check in [
                Check::Chat {
                    channel: channel.into(),
                },
                command("custom", Some(channel)),
            ] {
                let context = CheckContext::new(player, check);
                assert!(!evaluate([&every], &context, now).allowed, "{channel}");
                assert!(evaluate([&every], &context, end).allowed);
                assert_eq!(
                    evaluate([&stored], &context, now).allowed,
                    channel != "public"
                );
                let other = CheckContext::new(PlayerRef::generate(), context.check);
                assert!(evaluate([&every], &other, now).allowed);
            }
        }
        for check in [
            Check::Help,
            command("spawn", None),
            Check::Login,
            Check::Transfer,
            Check::Move,
            Check::Live,
        ] {
            assert!(evaluate([&every], &CheckContext::new(player, check), now).allowed);
        }
        // The scope of one channel can never stand for all of them.
        every.scope = SanctionScope::Channel(EVERY_CHANNEL.into());
        assert!(validate(&every).is_err());
        Ok(())
    }

    #[test]
    fn confinement_blocks_escape_and_game_actions_but_preserves_help() -> Result<(), Box<dyn Error>>
    {
        let now = "2026-01-01T00:00:00Z".parse()?;
        let end = "2026-01-02T00:00:00Z".parse()?;
        let destination = InstanceId::generate();
        let player = PlayerRef::generate();
        let mut sentence = term(player, SanctionKind::Confine { destination }, now);
        sentence.expires_at = Some(end);
        let mut ctx = CheckContext::new(player, Check::Transfer);
        ctx.server = Some(destination);
        assert!(evaluate([&sentence], &ctx, now).allowed);
        ctx.server = Some(InstanceId::generate());
        assert!(!evaluate([&sentence], &ctx, now).allowed);
        ctx.server = Some(destination);
        for check in [
            Check::Move,
            Check::Interact,
            Check::Inventory,
            command("spawn", None),
            Check::Chat {
                channel: "public".into(),
            },
        ] {
            ctx.check = check;
            assert!(!evaluate([&sentence], &ctx, now).allowed);
            assert!(evaluate([&sentence], &ctx, end).allowed);
        }
        ctx.check = Check::Help;
        assert!(evaluate([&sentence], &ctx, now).allowed);
        Ok(())
    }

    #[test]
    fn one_shots_require_live_delivery_and_kicks_require_an_exact_epoch() {
        let now = Timestamp::now();
        let player = PlayerRef::generate();
        let epoch = SessionEpoch::generate();
        let kick = term(player, SanctionKind::Kick { epoch }, now);
        let warning = term(player, SanctionKind::Warn, now);
        let terms = [&warning, &kick];
        let mut ctx = CheckContext::new(player, Check::Login);
        ctx.epoch = Some(epoch);
        assert!(evaluate(terms, &ctx, now).effects.is_empty());
        ctx.check = Check::Live;
        assert!(!evaluate(terms, &ctx, now).allowed);
        for generation in [Some(SessionEpoch::generate()), None] {
            ctx.epoch = generation;
            let decision = evaluate(terms, &ctx, now);
            assert!(decision.allowed);
            assert_eq!(decision.effects.len(), 1);
            assert_eq!(decision.effects[0].id, warning.id);
        }
    }

    #[test]
    fn address_selectors_are_canonical_network_bound_and_fail_closed_when_missing()
    -> Result<(), ApiError> {
        let now = Timestamp::now();
        let network = NetworkId::generate();
        let key = [0; 32];
        let player = PlayerRef::generate();
        let mut restriction = term(player, SanctionKind::Ban, now);
        let peer = Ipv4Addr::LOCALHOST;
        let mut ctx = CheckContext::new(PlayerRef::generate(), Check::Login);
        let range = address_range(&key, network, peer.into(), 24)?;
        restriction.address = Some(range);
        let missing = evaluate([&restriction], &ctx, now);
        assert!(!missing.allowed && missing.incomplete && missing.effects.is_empty());
        ctx.addresses = address_tokens(&key, network, peer.to_ipv6_mapped().into());
        assert!(verified_addresses(&ctx));
        assert!(ctx.addresses.contains(&range));
        assert!(!evaluate([&restriction], &ctx, now).allowed);
        restriction.address_exemptions.extend([player, ctx.subject]);
        assert!(evaluate([&restriction], &ctx, now).allowed);
        restriction.address_exemptions.remove(&ctx.subject);
        let neighbor = Ipv4Addr::from_bits(peer.to_bits() ^ 1);
        assert_eq!(range, address_range(&key, network, neighbor.into(), 24)?);
        restriction.address = Some(address_range(&key, network, neighbor.into(), 32)?);
        assert!(evaluate([&restriction], &ctx, now).allowed);
        ctx.subject = player;
        assert!(!evaluate([&restriction], &ctx, now).allowed);
        assert_ne!(
            range,
            address_range(&key, NetworkId::generate(), peer.into(), 24)?
        );
        assert!(address_range(&key, network, peer.into(), 33).is_err());
        assert!(address_range(&key, network, peer.into(), 0).is_err());
        let v6 = Ipv6Addr::LOCALHOST.into();
        ctx.addresses = address_tokens(&key, network, v6);
        assert!(verified_addresses(&ctx));
        assert!(
            ctx.addresses
                .remove(&address_range(&key, network, v6, 128)?)
        );
        assert!(!verified_addresses(&ctx));
        Ok(())
    }

    #[test]
    fn localization_selects_reviewed_text_and_rejects_invalid_terms() -> Result<(), Box<dyn Error>>
    {
        let now = "2026-01-02T00:00:00Z".parse()?;
        let player = PlayerRef::generate();
        let mut ban = term(player, SanctionKind::Ban, now);
        ban.explanation = Explanation::plain("Literal <text>");
        ban.explanation
            .translations
            .insert("de".into(), "<bold>Gesperrt</bold>".into());
        validate(&ban)?;
        let mut ctx = CheckContext::new(player, Check::Login);
        ctx.locale = "de_AT".into();
        assert_eq!(evaluate([&ban], &ctx, now).effects[0].message, "Gesperrt");
        ctx.locale = "en".into();
        assert_eq!(
            evaluate([&ban], &ctx, now).effects[0].message,
            "Literal <text>"
        );
        assert!(evaluate([&ban], &ctx, "2026-01-01T00:00:00Z".parse()?).allowed);
        ban.explanation.packaged = "<unbound>".into();
        assert!(validate(&ban).is_err());
        assert!(!evaluate([&ban], &ctx, now).allowed);
        ban.explanation = Explanation::plain("Expired");
        ban.expires_at = Some(now);
        assert!(validate(&ban).is_err());
        ban.expires_at = None;
        ban.scope = SanctionScope::Server(InstanceId::generate());
        assert!(evaluate([&ban], &ctx, now).incomplete);
        ban.scope = SanctionScope::Channel("party".into());
        assert!(validate(&ban).is_err());
        ban.kind = mute("private");
        assert!(validate(&ban).is_err());
        Ok(())
    }
}
