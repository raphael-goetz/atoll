//! Mask credentials and personal identifiers in relayed text (PL-026).
//!
//! The scanner works on whitespace-separated words and keeps the separators.
//! It masks values of credential-like keys (`password=…`, `"token": "…"`,
//! `rcon.password = …`), bearer credentials, long opaque tokens, e-mail
//! addresses, IPv4 addresses and UUIDs, which identify Minecraft players.
//! Over-masking an operator log is preferred to disclosing a secret.

const SECRET_KEYS: [&str; 9] = [
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "credential",
    "private_key",
];

fn secret_key(word: &str) -> bool {
    let key = word
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '[' | ']' | '{' | '}' | ',' | '-'))
        .to_ascii_lowercase();
    !key.is_empty()
        && (SECRET_KEYS.iter().any(|s| key.ends_with(s)) || key == "authorization" || key == "auth")
}

fn is_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

// Mask every 8-4-4-4-12 hex run inside a word.
fn mask_uuids(word: &str) -> Option<String> {
    let bytes = word.as_bytes();
    let mut out = String::new();
    let mut last = 0;
    let mut i = 0;
    while i + 36 <= bytes.len() {
        let candidate = &word[i..i + 36];
        let parts: Vec<&str> = candidate.split('-').collect();
        if word.is_char_boundary(i)
            && word.is_char_boundary(i + 36)
            && parts.len() == 5
            && [8, 4, 4, 4, 12]
                .iter()
                .zip(&parts)
                .all(|(len, part)| part.len() == *len && is_hex(part))
        {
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

fn ipv4(word: &str) -> bool {
    let host = word
        .trim_matches(|c: char| !c.is_ascii_digit())
        .split(':')
        .next()
        .unwrap_or_default();
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
}

fn email(word: &str) -> bool {
    let Some((local, domain)) = word.split_once('@') else {
        return false;
    };
    let local = local.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let domain = domain.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn opaque(word: &str) -> bool {
    let core = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')'));
    core.len() >= 32
        && core
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-+/=.".contains(&b))
        && core.bytes().any(|b| b.is_ascii_digit())
        && core.bytes().any(|b| b.is_ascii_alphabetic())
}

// Split `key=value` or `"key":"value"` at the first separator after the key.
fn assignment(word: &str) -> Option<(&str, &str)> {
    let at = word.find(['=', ':'])?;
    let (key, rest) = word.split_at(at);
    Some((key, &rest[1..]))
}

/// Return the masked text and whether anything was masked.
pub fn redact(text: &str) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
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
        let scheme = matches!(word, "Bearer" | "bearer" | "Basic" | "basic");
        if value_next && !matches!(word, "=" | ":") {
            if scheme {
                out.push_str(word);
                continue;
            }
            value_next = false;
            out.push_str("[redacted]");
            changed = true;
            continue;
        }
        if let Some((key, value)) = assignment(word)
            && secret_key(key)
        {
            out.push_str(key);
            out.push_str(&word[key.len()..=key.len()]);
            if value.trim_matches(|c| c == '"' || c == '\'').is_empty() {
                value_next = true;
            } else {
                out.push_str("[redacted]");
                changed = true;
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
        } else if ipv4(word) {
            Some("[ip]".to_owned())
        } else if let Some(masked) = mask_uuids(word) {
            Some(masked)
        } else if opaque(word) {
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

#[cfg(test)]
mod tests {
    use super::redact;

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
                "uuid 0f8fad5b-d9cb-469f-a165-70867728950e logged in",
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
