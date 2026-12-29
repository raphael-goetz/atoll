//! The stored answer to "who may join this network?". It lives beside the
//! other settings of a network, so `network.join` can show it. The identity
//! crate knows the people and owns the operations that change it.
//!
//! A network without a row lets everybody in. A closed network with a time
//! opens at that time without a write: every reader compares the clock. The
//! proxy's authority then stores the opening with [`reopen`], so a clock that
//! jumps back later cannot close the network again.

use std::time::Duration;

use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp, access::*};
use serde::{Deserialize, Serialize};

const SETTINGS: Table<NetworkId, Setting> = Table::new("network.access", 1);

/// Longer than anybody is between two proxies. The proof for that lasts ten
/// seconds, and a proxy may still hand it out until it knows of the change.
const ON_THE_WAY: Duration = Duration::from_secs(30);

/// What the door of a network does, without anything about a person.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Door {
    /// Who may join.
    pub access: Access,
    /// The owner's own sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Only with [`Access::Team`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopens_at: Option<Timestamp>,
}

/// The setting together with what a closed network goes back to.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    door: Door,
    /// The last door that was not closed. A network for invited people never
    /// opens to strangers only because it was closed for an hour.
    #[serde(default)]
    open: Door,
    /// When this change sent people home, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cleared_at: Option<Timestamp>,
}

impl Door {
    /// Whether the time to open again has come.
    pub fn due(&self, now: Timestamp) -> bool {
        self.access == Access::Team && self.reopens_at.is_some_and(|at| at <= now)
    }
}

impl Setting {
    /// The door as of `now`.
    pub fn at(&self, now: Timestamp) -> &Door {
        if self.door.due(now) {
            &self.open
        } else {
            &self.door
        }
    }

    /// The stored door of a network that opens again by itself.
    pub fn closing(&self) -> Option<&Door> {
        (self.door.access == Access::Team && self.door.reopens_at.is_some()).then_some(&self.door)
    }

    /// Whom a closed network lets in when it opens.
    pub fn reopens_for(&self) -> Access {
        self.open.access
    }

    /// Whether people were sent home so recently that somebody may have been
    /// on the way to another proxy, where nobody could tell them.
    pub fn just_cleared(&self, now: Timestamp) -> bool {
        self.cleared_at
            .and_then(|at| at.checked_add(ON_THE_WAY))
            .is_some_and(|end| now < end)
    }

    /// Check a change and return the setting it leads to.
    pub fn change(&self, input: &SetAccess, now: Timestamp) -> Result<Self, ApiError> {
        let message = input.message.as_deref().map(str::trim).unwrap_or_default();
        // The client would read a section sign as a colour.
        if message.chars().count() > MESSAGE_LENGTH
            || message.contains(|c: char| c.is_control() || c == '§')
        {
            return Err(invalid(format!(
                "Write one sentence of at most {MESSAGE_LENGTH} characters, without line breaks and colour codes."
            )));
        }
        if input.access == Access::Everyone && !message.is_empty() {
            return Err(invalid(
                "Nobody is refused while everyone can join, so leave out the sentence.",
            ));
        }
        if input.reopens_at.is_some() && input.access != Access::Team {
            return Err(invalid(
                "Only a network that is closed for players can open again by itself.",
            ));
        }
        if input.reopens_at.is_some_and(|at| at <= now) {
            return Err(invalid("Choose a time in the future to open again."));
        }
        let door = Door {
            access: input.access,
            message: (!message.is_empty()).then(|| message.to_owned()),
            reopens_at: input.reopens_at,
        };
        let open = if door.access == Access::Team {
            match self.at(now) {
                Door {
                    access: Access::Team,
                    ..
                } => self.open.clone(),
                open => open.clone(),
            }
        } else {
            door.clone()
        };
        Ok(Self {
            door,
            open,
            cleared_at: input.send_home.then_some(now),
        })
    }
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

/// The setting of a network, or the default that lets everybody in.
pub fn load(tx: &impl ReadTransaction, network: NetworkId) -> Result<Setting, ApiError> {
    Ok(tx
        .get(SETTINGS, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

/// Store a setting that [`Setting::change`] returned.
pub fn store(tx: &mut WriteTx, network: NetworkId, setting: &Setting) -> Result<(), ApiError> {
    tx.put(SETTINGS, &network, setting, None)?;
    Ok(())
}

/// Open a network whose time has come, for good. `seen` is the door that the
/// caller found due. False if somebody has changed the setting since.
pub fn reopen(tx: &mut WriteTx, network: NetworkId, seen: &Door) -> Result<bool, ApiError> {
    let mut setting = load(tx, network)?;
    if setting.door != *seen || seen.access != Access::Team || seen.reopens_at.is_none() {
        return Ok(false);
    }
    setting.door = setting.open.clone();
    store(tx, network, &setting)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_store::{Storage, Store};

    use super::*;

    fn set(access: Access) -> SetAccess {
        SetAccess {
            access,
            ..SetAccess::default()
        }
    }

    #[test]
    fn a_closed_network_goes_back_to_the_people_it_let_in_before() -> Result<(), ApiError> {
        let now = Timestamp::now();
        let later = now.checked_add(Duration::from_secs(60)).unwrap();
        let invited = Setting::default().change(
            &SetAccess {
                message: Some(" Ask in the club. ".into()),
                ..set(Access::Invited)
            },
            now,
        )?;
        let closing = SetAccess {
            reopens_at: Some(later),
            message: Some("We build.".into()),
            ..set(Access::Team)
        };
        // Closing it twice must not make "closed" the state to go back to.
        let closed = invited.change(&closing, now)?.change(&closing, now)?;
        assert_eq!(closed.at(now).access, Access::Team);
        assert_eq!(closed.at(later), invited.at(now));
        assert_eq!(
            closed.at(later).message.as_deref(),
            Some("Ask in the club.")
        );
        // A change after the time starts from the open state, not the stored one.
        let again = closed.change(&set(Access::Team), later)?;
        assert_eq!(again.reopens_for(), Access::Invited);
        assert_eq!(again.at(later).reopens_at, None);
        Ok(())
    }

    #[test]
    fn people_are_sent_home_from_between_two_proxies_only_at_first() -> Result<(), ApiError> {
        let now = Timestamp::now();
        let after = |seconds| now.checked_add(Duration::from_secs(seconds)).unwrap();
        let clearing = SetAccess {
            send_home: true,
            ..set(Access::Invited)
        };
        let cleared = Setting::default().change(&clearing, now)?;
        assert!(cleared.just_cleared(now) && cleared.just_cleared(after(20)));
        // Somebody whose invitation ends later stays until they leave.
        assert!(!cleared.just_cleared(after(30)));
        let next = cleared.change(&set(Access::Invited), after(1))?;
        assert!(!next.just_cleared(after(1)));
        Ok(())
    }

    #[test]
    fn an_opening_is_stored_once_and_never_undoes_a_newer_setting() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store_ = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let at = now.checked_add(Duration::from_secs(60)).unwrap();
        let closing = SetAccess {
            reopens_at: Some(at),
            ..set(Access::Team)
        };
        store_.write(|tx| {
            assert_eq!(load(tx, network)?.at(now).access, Access::Everyone);
            let closed = Setting::default().change(&closing, now)?;
            store(tx, network, &closed)?;
            let seen = closed.at(now).clone();
            assert!(reopen(tx, network, &seen)?);
            // The clock went back. The network stays open.
            assert_eq!(load(tx, network)?.at(now).access, Access::Everyone);
            assert!(!reopen(tx, network, &seen)?);
            // Somebody closed it again without a time.
            let closed = load(tx, network)?.change(&set(Access::Team), now)?;
            store(tx, network, &closed)?;
            assert!(!reopen(tx, network, &seen)?);
            assert_eq!(load(tx, network)?.at(at).access, Access::Team);
            Ok(())
        })
    }

    #[test]
    fn a_sentence_and_a_time_must_make_sense() {
        let now = Timestamp::now();
        let refused = |input: SetAccess| Setting::default().change(&input, now).is_err();
        for text in ["a\nb", "§cred", &"x".repeat(121)] {
            assert!(refused(SetAccess {
                message: Some(text.into()),
                ..set(Access::Team)
            }));
        }
        assert!(!refused(SetAccess {
            message: Some("ä".repeat(120)),
            ..set(Access::Team)
        }));
        assert!(refused(SetAccess {
            message: Some("Hello".into()),
            ..set(Access::Everyone)
        }));
        for (access, at) in [
            (Access::Team, Some(now)),
            (Access::Invited, now.checked_add(Duration::from_secs(60))),
        ] {
            assert!(refused(SetAccess {
                reopens_at: at,
                ..set(access)
            }));
        }
    }
}
