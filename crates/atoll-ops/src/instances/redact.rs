//! Mask credentials and personal identifiers in relayed text (PL-026).
//!
//! The scanner works on whitespace-separated words and keeps the separators.
//! It masks values of credential-like keys (`password=…`, `"token": "…"`,
//! `rcon.password = …`), bearer credentials, long opaque tokens, e-mail
//! addresses, IP addresses, chat lines, player UUIDs and account references.
//! A content digest in the field `digest=` stays readable.
//! Over-masking an operator log is preferred to disclosing a secret.

use atoll_types::{
    AccountId, TokenId,
    players::{LinkId, PlayerRef, SessionEpoch},
};

const SECRET_KEYS: [&str; 12] = [
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "credential",
    "private_key",
    "cookie",
    "atoll_session",
    "session_key",
];

fn secret_key(word: &str) -> bool {
    let key = word
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '[' | ']' | '{' | '}' | ',' | '-'))
        .to_ascii_lowercase();
    !key.is_empty()
        && (SECRET_KEYS.iter().any(|s| key.ends_with(s)) || key == "authorization" || key == "auth")
}

// Mask every 8-4-4-4-12 hex run inside a word.
fn mask_uuids(word: &str) -> Option<String> {
    let bytes = word.as_bytes();
    let mut out = String::new();
    let mut last = 0;
    let mut i = 0;
    while i + 36 <= bytes.len() {
        // Never slice a string on a byte offset until the entire match is
        // known to be ASCII. Diagnostic text can contain any UTF-8.
        if bytes[i..i + 36].iter().enumerate().all(|(j, b)| {
            if matches!(j, 8 | 13 | 18 | 23) {
                *b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        }) {
            out.push_str(&word[last..i]);
            out.push_str("[uuid]");
            i += 36;
            last = i;
        } else {
            i += 1;
        }
    }
    (last > 0).then(|| {
        out.push_str(&word[last..]);
        out
    })
}

pub(crate) fn address(word: &str) -> bool {
    // Include bracketed peers, socket addresses and compact structured fields.
    word.split([
        '=', '/', '"', '\'', ',', ';', '[', ']', '(', ')', '<', '>', '{', '}', '%', '?', '&', '!',
    ])
    .any(|candidate| {
        let host = candidate.trim_matches('.');
        host.parse::<std::net::IpAddr>().is_ok()
            || host.parse::<std::net::SocketAddr>().is_ok()
            || host
                .split(':')
                .any(|part| part.parse::<std::net::Ipv4Addr>().is_ok())
    })
}

// Some references are shorter than a generic opaque token. Parse complete
// values at field and URL boundaries without masking operation IDs or digests.
pub(crate) fn personal_id(word: &str) -> bool {
    word.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|value| {
            (value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
                || value.parse::<PlayerRef>().is_ok()
                || value.parse::<SessionEpoch>().is_ok()
                || value.parse::<LinkId>().is_ok()
                || value.parse::<AccountId>().is_ok()
                || value.parse::<TokenId>().is_ok()
        })
}

fn email(word: &str) -> bool {
    let Some((local, domain)) = word.split_once('@') else {
        return false;
    };
    let local = local.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let domain = domain
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-'))
        .next()
        .unwrap_or_default();
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.')
}

// Measure a field name and its value apart, so that a short ID does not become
// a token through the name in front of it. Base64 can end in `=`. Such padding
// counts towards the text before it, which may be the secret itself.
fn opaque(word: &str) -> bool {
    let core = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')'));
    let at = core.find('=').unwrap_or(core.len());
    let after = core[at..].trim_start_matches('=');
    let name = &core[..core.len() - after.len()];
    let value = core.get(at + 1..).unwrap_or_default();
    (name.len() >= 32 || value.len() >= 32)
        && core
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-+/=.".contains(&b))
        && core.bytes().any(|b| b.is_ascii_digit())
        && core.bytes().any(|b| b.is_ascii_alphabetic())
}

// Operators compare the digest that a server logs for a checkpoint or a game
// build with the files. It names content, unlike a bare or renamed hex value.
fn content_digest(word: &str) -> bool {
    word.strip_prefix("digest=").is_some_and(|value| {
        value.len() == 64
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

// Split `key=value` or `"key":"value"` at the first separator after the key.
fn assignment(word: &str) -> Option<(&str, &str)> {
    let at = word.find(['=', ':'])?;
    let (key, rest) = word.split_at(at);
    Some((key, &rest[1..]))
}

fn chat(word: &str) -> bool {
    let marker = word.to_ascii_lowercase();
    marker.contains("<chat>")
        || marker.contains("[chat]")
        || marker.split([',', '&', '?', ';', '{']).any(|segment| {
            assignment(segment).is_some_and(|(key, _)| {
                matches!(
                    key.trim_matches(['"', '\'']),
                    "chat" | "chat_message" | "private_message"
                )
            })
        })
}

/// Return the masked text and whether it contains protected content.
pub fn redact(text: &str) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    // A monitor can already have masked a line before the control host sees it.
    let mut changed = ["[redacted]", "[email]", "[ip]", "[uuid]", "[token]"]
        .iter()
        .any(|marker| text.contains(marker));
    // The previous word named a secret whose value follows.
    let mut value_next = false;
    let mut rest = text;
    while !rest.is_empty() {
        let space = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..space]);
        rest = &rest[space..];
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let word = &rest[..end];
        rest = &rest[end..];
        if word.is_empty() {
            continue;
        }
        if chat(word) {
            out.push_str("[redacted]");
            changed = true;
            value_next = false;
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
            continue;
        }
        let scheme = word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic");
        if value_next && !matches!(word, "=" | ":") {
            if scheme {
                out.push_str(word);
                continue;
            }
            value_next = false;
            out.push_str("[redacted]");
            if unclosed_quote(word) {
                rest = rest.find('\n').map_or("", |end| &rest[end..]);
            }
            changed = true;
            continue;
        }
        if let Some((key, value)) = assignment(word)
            && secret_key(key)
        {
            out.push_str(key);
            out.push_str(&word[key.len()..=key.len()]);
            if value.is_empty()
                || value.eq_ignore_ascii_case("bearer")
                || value.eq_ignore_ascii_case("basic")
            {
                value_next = true;
            } else {
                out.push_str("[redacted]");
                if unclosed_quote(value) {
                    rest = rest.find('\n').map_or("", |end| &rest[end..]);
                }
                changed = true;
            }
            continue;
        }
        if let Some((_, value)) = word
            .split([',', '&', '?', ';', '{'])
            .skip(1)
            .filter_map(assignment)
            .find(|(key, _)| secret_key(key))
        {
            out.push_str("[redacted]");
            changed = true;
            value_next = value.is_empty();
            if unclosed_quote(value) {
                rest = rest.find('\n').map_or("", |end| &rest[end..]);
            }
            continue;
        }
        if secret_key(word) || scheme {
            value_next = true;
            out.push_str(word);
            continue;
        }
        let masked = if email(word) {
            Some("[email]".to_owned())
        } else if address(word) {
            Some("[ip]".to_owned())
        } else if personal_id(word) {
            Some("[redacted]".to_owned())
        } else if let Some(masked) = mask_uuids(word) {
            Some(masked)
        } else if opaque(word) && !content_digest(word) {
            Some("[token]".to_owned())
        } else {
            None
        };
        match masked {
            Some(masked) => {
                out.push_str(&masked);
                changed = true;
            }
            None => out.push_str(word),
        }
    }
    (out, changed)
}

fn unclosed_quote(word: &str) -> bool {
    word.starts_with(['"', '\'']) && !word[1..].contains(&word[..1])
}

/// Install the binary's crash diagnostic before handling untrusted requests.
/// A panic payload, thread name and backtrace may all contain user input or
/// private paths. Keep the source file name, line and column for troubleshooting.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write;
        let mut err = std::io::stderr().lock();
        if let Some(location) = info.location() {
            let file = location
                .file()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("unknown");
            let _ = writeln!(
                err,
                "Atoll panic at {file}:{}:{}",
                location.line(),
                location.column()
            );
        } else {
            let _ = writeln!(err, "Atoll panic");
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn masks_typed_references_and_compact_uuids_inside_fields() {
        for id in [
            super::AccountId::generate().to_string(),
            super::PlayerRef::generate().to_string(),
            super::SessionEpoch::generate().to_string(),
            super::LinkId::generate().to_string(),
            super::TokenId::generate().to_string(),
            "0".repeat(32),
        ] {
            let (masked, changed) = redact(&format!("field=/path/{id}?ok=1"));
            assert!(changed);
            assert!(!masked.contains(&id));
        }
        let operation = atoll_types::OperationId::generate().to_string();
        assert_eq!(redact(&operation), (operation.clone(), false));
        assert_eq!(
            redact("secret=\" several words\"\nnext"),
            ("secret=[redacted]\nnext".into(), true)
        );
    }

    #[test]
    fn masks_chat_peers_and_quoted_values_without_slicing_unicode() {
        let unicode = "漢🦀".repeat(12);
        assert_eq!(redact(&unicode), (unicode.clone(), false));
        for marker in ["<chat>", "[CHAT]", "chat=", "chat_message:"] {
            let input = format!("INFO {marker} {unicode} more words\nnext");
            assert_eq!(redact(&input), ("INFO [redacted]\nnext".into(), true));
        }
        let peer = std::net::Ipv6Addr::LOCALHOST;
        assert_eq!(redact(&format!("peer=[{peer}]:22")), ("[ip]".into(), true));
        assert_eq!(
            redact("secret=\"several words\"\nnext"),
            ("secret=[redacted]\nnext".into(), true)
        );
    }

    #[test]
    fn a_logged_content_digest_stays_readable() {
        let hex = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
        let line = format!("INFO world checkpoint published digest={hex} elapsed_ms=12");
        assert_eq!(redact(&line), (line.clone(), false));
        // Only the exact field with an exact digest is exempt.
        for word in [
            format!("key={hex}"),
            format!("digest={hex}0"),
            format!("digest={}", hex.to_uppercase()),
            format!("digest={}", &hex[1..]),
        ] {
            assert_eq!(redact(&word), ("[token]".into(), true), "{word}");
        }
        let (masked, _) = redact(&format!("player=203.0.113.7 digest={hex} token={hex}"));
        assert_eq!(masked, format!("[ip] digest={hex} token=[redacted]"));
    }

    #[test]
    fn a_logged_release_id_stays_readable_and_a_token_does_not() {
        let [previous, release] = [(); 2].map(|()| atoll_types::ReleaseId::generate());
        for line in [
            format!("INFO live content applied tick=12 previous={previous} release={release}"),
            format!("WARN content update refused release={release} error=\"too late\""),
        ] {
            assert_eq!(redact(&line), (line.clone(), false));
        }

        // 32 characters each, the padding of the last two included.
        let token = "x1Y2".repeat(8);
        let one = format!("{}=", &token[..31]);
        let two = format!("{}==", &token[..30]);
        for secret in [&token, &one, &two] {
            for word in [
                secret.clone(),
                format!("key={secret}"),
                format!("{secret}."),
                format!("\"{secret}\""),
                format!("'key={secret}',"),
            ] {
                assert_eq!(redact(&word), ("[token]".into(), true), "{word}");
            }
        }
        // The name can supply the only letters of the word.
        let digits = format!("id={}", "12345678".repeat(5));
        assert_eq!(redact(&digits), ("[token]".into(), true));
    }

    #[test]
    fn credentials_and_personal_identifiers_are_masked() {
        for (input, expected) in [
            ("rcon.password = hunter2", "rcon.password = [redacted]"),
            ("password=hunter2 next", "password=[redacted] next"),
            (r#"{"token":"abc"}"#, r#"{"token":[redacted]"#),
            (
                "Authorization: Bearer abc.def",
                "Authorization: Bearer [redacted]",
            ),
            ("sent Bearer abc.def", "sent Bearer [redacted]"),
            ("mail admin@example.org now", "mail [email] now"),
            ("from 203.0.113.7:25565 joined", "from [ip] joined"),
            (
                "uuid cccccccc-cccc-4ccc-8ccc-cccccccccccc logged in",
                "uuid [uuid] logged in",
            ),
            (
                "key 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
                "key [token]",
            ),
        ] {
            let (masked, changed) = redact(input);
            assert_eq!(masked, expected, "{input}");
            assert!(changed, "{input}");
        }
        let plain = "Done (1.2s)! For help, type help\twith  spaces";
        assert_eq!(redact(plain), (plain.to_owned(), false));
    }
}
