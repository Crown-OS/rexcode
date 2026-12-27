use std::fmt;
use std::num::NonZeroU128;
use std::str::FromStr;

/// An ID was not 32 lowercase hexadecimal digits, or was zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected a non-zero ID of 32 lowercase hexadecimal digits")]
pub struct ParseIdError;

fn parse(text: &str) -> Result<NonZeroU128, ParseIdError> {
    let lower_hex = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if text.len() != 32 || !text.bytes().all(lower_hex) {
        return Err(ParseIdError);
    }
    let value = u128::from_str_radix(text, 16).map_err(|_| ParseIdError)?;
    NonZeroU128::new(value).ok_or(ParseIdError)
}

// The protocol does not generate IDs. Senders must supply globally unique values.
macro_rules! durable_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(NonZeroU128);

        impl $name {
            pub const fn new(value: NonZeroU128) -> Self {
                Self(value)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{:032x}", self.0.get())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer)?
                    .parse()
                    .map_err(serde::de::Error::custom)
            }
        }

        impl FromStr for $name {
            type Err = ParseIdError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                parse(text).map(Self)
            }
        }
    };
}

durable_id!(CommandId);
durable_id!(ConversationId);
durable_id!(MessageId);
