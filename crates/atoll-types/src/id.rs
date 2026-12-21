use std::{fmt, str::FromStr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Why a typed identifier could not be decoded.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, thiserror::Error,
)]
#[serde(rename_all = "snake_case")]
pub enum ParseIdError {
    /// The identifier is missing the expected type prefix.
    #[error("incorrect identifier prefix")]
    WrongPrefix,
    /// The payload is malformed or is not a canonical 128-bit ULID.
    #[error("invalid canonical ULID")]
    InvalidUlid,
}

/// Define a resource ID with a distinct lowercase prefix and a canonical ULID.
///
/// Pass the prefix without its separator. The generated type serializes as
/// `prefix_` followed by 26 uppercase Crockford Base32 digits. Native services
/// can mint new IDs with `generate()`.
///
/// ```
/// atoll_types::define_id!(ProjectId, "prj");
/// let text = "prj_01J00000000000000000000000";
/// let id = text.parse::<ProjectId>()?;
/// assert_eq!(id.to_string(), text);
/// # Ok::<(), atoll_types::ParseIdError>(())
/// ```
#[macro_export]
macro_rules! define_id {
    ($name:ident, $prefix:literal) => {
        const _: () = {
            let bytes = $prefix.as_bytes();
            assert!(!bytes.is_empty());
            let mut i = 0;
            while i < bytes.len() {
                assert!(bytes[i].is_ascii_lowercase());
                i += 1;
            }
        };

        #[doc = concat!("A `", stringify!($name), "` serialized as `", $prefix, "_` and a canonical ULID.")]
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
        pub struct $name($crate::__private::ulid::Ulid);

        impl $name {
            /// The exact wire prefix, including the separator.
            pub const PREFIX: &'static str = concat!($prefix, "_");

            /// Mint a fresh ID from the current time and random bits.
            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
            pub fn generate() -> Self {
                Self($crate::__private::ulid::Ulid::generate())
            }

            /// Tag an existing ULID with this resource type.
            pub const fn from_ulid(id: $crate::__private::ulid::Ulid) -> Self {
                Self(id)
            }

            /// Extract the underlying ULID for storage or indexing.
            pub const fn into_ulid(self) -> $crate::__private::ulid::Ulid {
                self.0
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                write!(f, "{}{}", Self::PREFIX, self.0)
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::ParseIdError;

            fn from_str(text: &str) -> ::std::result::Result<Self, Self::Err> {
                let digits = text.strip_prefix(Self::PREFIX)
                    .ok_or($crate::ParseIdError::WrongPrefix)?;
                let id = $crate::__private::ulid::Ulid::from_string(digits)
                    .map_err(|_| $crate::ParseIdError::InvalidUlid)?;
                // 26 digits can encode 130 bits. Reject overflow and aliases
                // instead of silently mapping distinct strings to the same ID.
                let mut buf = [0; $crate::__private::ulid::ULID_LEN];
                if id.array_to_str(&mut buf) != digits {
                    return Err($crate::ParseIdError::InvalidUlid);
                }
                Ok(Self(id))
            }
        }

        impl $crate::__private::serde::Serialize for $name {
            fn serialize<S: $crate::__private::serde::Serializer>(
                &self, serializer: S,
            ) -> ::std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> $crate::__private::serde::Deserialize<'de> for $name {
            fn deserialize<D: $crate::__private::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> ::std::result::Result<Self, D::Error> {
                let text = <::std::string::String as $crate::__private::serde::Deserialize>::deserialize(deserializer)?;
                text.parse().map_err($crate::__private::serde::de::Error::custom)
            }
        }

        impl $crate::__private::schemars::JsonSchema for $name {
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(
                _: &mut $crate::__private::schemars::SchemaGenerator,
            ) -> $crate::__private::schemars::Schema {
                $crate::__private::schemars::json_schema!({
                    "type": "string",
                    "pattern": concat!("^", $prefix, "_[0-7][0-9A-HJKMNP-TV-Z]{25}$"),
                })
            }
        }
    };
}

define_id!(NetworkId, "net");
define_id!(NodeId, "nod");
define_id!(GroupId, "grp");
define_id!(TemplateId, "tpl");
define_id!(InstanceId, "ins");
define_id!(AccountId, "acc");
define_id!(TokenId, "tok");
define_id!(OperationId, "op");
define_id!(ReleaseId, "rel");
define_id!(ContentId, "cnt");
define_id!(CaseId, "case");
define_id!(AppealId, "apl");
define_id!(TicketId, "tkt");

/// A Minecraft player UUID, serialized as a hyphenated UUID without a prefix.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PlayerId(pub Uuid);

impl fmt::Display for PlayerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for PlayerId {
    type Err = uuid::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}
