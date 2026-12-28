//! The recovery key, made or checked in this browser. Same text as
//! `atoll backup keygen` writes; the tests compare both ways with the store,
//! which owns the format. Only the recipient, the public half, may leave this
//! module towards the server.
//!
//! Key files look alike and only one opens the backups. So every key has a
//! mark, the start of its public half, wherever a person meets it.
use std::fmt::Write;

use dioxus::prelude::*;

use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

use super::super::private;

const SECRET: &str = "atoll-recovery-v1-";
pub(super) const RECIPIENT: &str = "atoll-recipient-v1-";

/// The public half of a key, and nothing else.
pub(crate) fn is_recipient(value: &str) -> bool {
    value
        .strip_prefix(RECIPIENT)
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The first eight characters of the public half. Empty for anything else.
pub(crate) fn mark(recipient: &str) -> String {
    match recipient.strip_prefix(RECIPIENT) {
        Some(hex) if is_recipient(recipient) => hex[..8].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// What the key file of this recipient is called.
pub(super) fn file_name(recipient: &str) -> String {
    match mark(recipient) {
        mark if mark.is_empty() => "atoll-recovery.key".into(),
        mark => format!("atoll-recovery-{mark}.key"),
    }
}

/// The public half of the key in a file, or `None` when it holds no key.
fn recipient_of(file: &[u8]) -> Option<String> {
    let hex = std::str::from_utf8(file)
        .ok()?
        .trim()
        .strip_prefix(SECRET)?;
    if hex.len() != 64 {
        return None;
    }
    let mut bytes = Zeroizing::new([0u8; 32]);
    let (pairs, _) = hex.as_bytes().as_chunks();
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        let digit = |c: u8| char::from(c).to_digit(16);
        *byte = u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()?;
    }
    let secret = Box::new(StaticSecret::from(*bytes));
    Some(public_half(&secret))
}

fn public_half(secret: &StaticSecret) -> String {
    let mut recipient = RECIPIENT.to_owned();
    hex(&mut recipient, PublicKey::from(secret).as_bytes());
    recipient
}

/// Wiped on drop. Deliberately neither `Clone` nor `Debug`. The box keeps one
/// copy in memory when the value moves.
pub(super) struct NewKey {
    secret: Box<StaticSecret>,
    recipient: String,
}

fn hex(out: &mut String, bytes: &[u8]) {
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
}

impl NewKey {
    /// `None` when the browser has no secure random source.
    pub(super) fn make() -> Option<Self> {
        let mut bytes = Zeroizing::new([0u8; 32]);
        if !private::random(&mut bytes[..]) {
            return None;
        }
        let secret = Box::new(StaticSecret::from(*bytes));
        let recipient = public_half(&secret);
        #[cfg(test)]
        tests::ALIVE.set(tests::ALIVE.get() + 1);
        Some(Self { secret, recipient })
    }

    /// The public half.
    pub(super) fn recipient(&self) -> &str {
        &self.recipient
    }

    /// The content of the key file. Reserve the full length first: a string
    /// that grows leaves its old buffer behind unwiped.
    pub(super) fn text(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(SECRET.len() + 65));
        text.push_str(SECRET);
        hex(&mut text, self.secret.as_bytes());
        text.push('\n');
        text
    }
}

#[derive(Clone, PartialEq)]
enum Checked {
    No,
    Reading,
    /// Only the public half stays.
    Key(String),
    NoKey,
    Unreadable,
}

/// Read a key file in this browser, compare its public half and forget it.
/// Without `expected` it only says which key it is.
#[component]
pub(super) fn CheckFile(
    id: String,
    #[props(default = "Check a key file")] label: &'static str,
    expected: Option<String>,
    /// The public half of a key that is the expected one, or any key.
    #[props(default)]
    on_key: EventHandler<String>,
) -> Element {
    let mut checked = use_signal(|| Checked::No);
    // An answer about one key must not stand beside the next one.
    let mut about = use_signal(|| expected.clone());
    // A new field forgets the file and lets the person choose it again.
    let mut round = use_signal(|| 0u32);
    let wanted = expected.clone();
    let choose = use_callback(move |file: dioxus::html::FileData| {
        let wanted = wanted.clone();
        about.set(wanted.clone());
        checked.set(Checked::Reading);
        spawn(async move {
            let Some(mut bytes) = private::read(file).await else {
                checked.set(Checked::Unreadable);
                return;
            };
            let found = recipient_of(&bytes);
            bytes.zeroize();
            checked.set(match found {
                None => Checked::NoKey,
                Some(found) => {
                    match wanted {
                        None => on_key.call(found.clone()),
                        Some(wanted) if wanted.eq_ignore_ascii_case(&found) => on_key.call(wanted),
                        Some(_) => {}
                    }
                    Checked::Key(found)
                }
            });
        });
    });
    let state = if about() == expected {
        checked()
    } else {
        Checked::No
    };
    let reading = state == Checked::Reading;
    let name = expected.as_deref().map(file_name);
    rsx! {
        div { class:"ui-row",
            span { class:"ui-file-pick",
                "{label}"
                for visit in [round()] {
                    input { key:"{visit}", id:"{id}", r#type:"file", accept:".key,.txt", aria_label:label, disabled:reading,
                        onchange:move |event| {
                            let file = event.files().into_iter().next();
                            round += 1;
                            if let Some(file) = file { choose.call(file); }
                        } }
                }
            }
        }
        match state {
            Checked::No => rsx! {},
            Checked::Reading => rsx! { p { role:"status", "Reading the file…" } },
            Checked::Key(found) => match &expected {
                None => rsx! { p { role:"status", "This is the recovery key {mark(&found)}." } },
                Some(expected) if expected.eq_ignore_ascii_case(&found) => rsx! {
                    p { role:"status", "This key opens your backups." }
                },
                Some(expected) => rsx! {
                    p { role:"alert", "This key belongs to other backups. It is the key {mark(&found)}, and yours is {mark(expected)}." }
                },
            },
            Checked::NoKey => rsx! {
                p { role:"alert",
                    "This file isn’t a recovery key."
                    if let Some(name) = name { " Look for {name}." }
                }
            },
            Checked::Unreadable => rsx! { p { role:"alert", "Couldn’t read this file. Choose it again." } },
        }
    }
}

#[cfg(test)]
impl Drop for NewKey {
    fn drop(&mut self) {
        tests::ALIVE.set(tests::ALIVE.get() - 1);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use atoll_store::backup::RecoveryKey;
    use std::cell::Cell;

    thread_local! {
        /// Keys that a dialog still holds.
        pub(crate) static ALIVE: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn the_store_reads_the_saved_key_and_agrees_on_its_recipient() {
        let key = NewKey::make().unwrap();
        let text = key.text();
        assert_eq!(text.capacity(), text.len(), "the buffer never grew");
        let parsed = RecoveryKey::parse(&text).unwrap();
        assert_eq!(parsed.recipient().to_string(), key.recipient());
        assert_eq!(*parsed.encode(), *text);
        assert_ne!(NewKey::make().unwrap().recipient(), key.recipient());
        assert_eq!(recipient_of(text.as_bytes()).unwrap(), key.recipient());
    }

    #[test]
    fn a_key_file_from_the_terminal_is_read_like_the_store_reads_it() {
        let key = RecoveryKey::generate().unwrap();
        let recipient = key.recipient().to_string();
        let text = key.encode();
        let loud = format!(
            "\r\n{SECRET}{}\r\n",
            text.trim().strip_prefix(SECRET).unwrap().to_uppercase()
        );
        for text in [text.as_str(), text.trim(), &loud] {
            assert_eq!(
                recipient_of(text.as_bytes()),
                RecoveryKey::parse(text)
                    .ok()
                    .map(|k| k.recipient().to_string())
            );
        }
        assert_eq!(recipient_of(text.as_bytes()), Some(recipient.clone()));
        let short = &text.trim()[..text.trim().len() - 1];
        for wrong in [
            "",
            short,
            &recipient,
            &format!("{short}g"),
            &format!("{short}é"),
        ] {
            assert!(recipient_of(wrong.as_bytes()).is_none());
            assert!(RecoveryKey::parse(wrong).is_err());
        }
        assert!(recipient_of(&[0xff; 82]).is_none());
        assert_eq!(mark(&recipient).len(), 8);
        assert!(recipient.contains(&format!("-v1-{}", mark(&recipient))));
        assert_eq!(
            file_name(&recipient),
            format!("atoll-recovery-{}.key", mark(&recipient))
        );
        assert_eq!(mark("atoll-recipient-v1-é"), "");
    }

    #[test]
    fn a_browser_without_secure_randomness_makes_no_key() {
        private::fixture::BROKEN.set(true);
        assert!(NewKey::make().is_none());
        private::fixture::BROKEN.set(false);
    }
}
