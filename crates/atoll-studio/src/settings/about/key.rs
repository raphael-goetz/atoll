//! The recovery key, made in this browser. Same text as `atoll backup keygen`
//! writes; the tests read it back with the store, which owns the format.
//! Only [`NewKey::recipient`] may leave this module towards the server.
use std::fmt::Write;

use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use super::super::private;

const SECRET: &str = "atoll-recovery-v1-";
pub(super) const RECIPIENT: &str = "atoll-recipient-v1-";
pub(super) const FILE: &str = "atoll-recovery.key";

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
        let mut recipient = RECIPIENT.to_owned();
        hex(&mut recipient, PublicKey::from(&*secret).as_bytes());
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
    }

    #[test]
    fn a_browser_without_secure_randomness_makes_no_key() {
        private::fixture::BROKEN.set(true);
        assert!(NewKey::make().is_none());
        private::fixture::BROKEN.set(false);
    }
}
