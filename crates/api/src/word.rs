//! Words from `rules`' closed lists, in JSON.
//!
//! - [`Word<T>`] is strict: a word this version doesn't know is refused. Requests use it, so an
//!   unknown word is refused on write.
//! - [`OpenWord<T>`] keeps a word it doesn't know as text. Answers use it, so an older client
//!   shows a newer server's word as it is, never the nearest known one (plan 02, 2.2 rule 7).

use rules::ClosedList;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;

/// A word of the closed list `T`, known to this version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Word<T>(pub T);

/// A word of the closed list `T`, or a word this version doesn't know, kept as it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OpenWord<T> {
    Known(T),
    Unknown(String),
}

impl<T: ClosedList> OpenWord<T> {
    pub fn known(&self) -> Option<T> {
        match self {
            OpenWord::Known(t) => Some(*t),
            OpenWord::Unknown(_) => None,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            OpenWord::Known(t) => t.as_str(),
            OpenWord::Unknown(s) => s,
        }
    }
}

impl<T> From<T> for OpenWord<T> {
    fn from(t: T) -> Self {
        OpenWord::Known(t)
    }
}

impl<T> From<T> for Word<T> {
    fn from(t: T) -> Self {
        Word(t)
    }
}

impl<T: ClosedList> Serialize for Word<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0.as_str())
    }
}

impl<'de, T: ClosedList> Deserialize<'de> for Word<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = Cow::<str>::deserialize(d)?;
        T::parse(&s)
            .map(Word)
            .ok_or_else(|| D::Error::custom(format!("`{s}` is not a known {}", T::LIST)))
    }
}

impl<T: ClosedList> Serialize for OpenWord<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de, T: ClosedList> Deserialize<'de> for OpenWord<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match T::parse(&s) {
            Some(t) => OpenWord::Known(t),
            None => OpenWord::Unknown(s),
        })
    }
}

/// `session_word` → `SessionWord`: the name a list's type has in schemas and TypeScript.
pub fn type_name(list: &str) -> String {
    list.split('_')
        .map(|part| {
            let mut c = part.chars();
            match c.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

impl<T: ClosedList> JsonSchema for Word<T> {
    fn schema_name() -> Cow<'static, str> {
        Cow::Owned(type_name(T::LIST))
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let labels: serde_json::Map<String, serde_json::Value> = T::ALL
            .iter()
            .map(|w| (w.as_str().to_owned(), w.label().into()))
            .collect();
        json_schema!({
            "type": "string",
            "enum": T::words(),
            "x-labels": labels,
        })
    }
}

impl<T: ClosedList> JsonSchema for OpenWord<T> {
    fn schema_name() -> Cow<'static, str> {
        Cow::Owned(format!("{}OrUnknown", type_name(T::LIST)))
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let known = generator.subschema_for::<Word<T>>();
        json_schema!({
            "description": "A word of the list, or a newer word this version doesn't know: show it as it is.",
            "anyOf": [known, { "type": "string" }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::session::SessionState;

    #[test]
    fn strict_words_refuse_unknown_ones_and_open_words_keep_them() {
        let w: Word<SessionState> = serde_json::from_str("\"idle\"").unwrap();
        assert_eq!(w.0, SessionState::Idle);
        assert!(serde_json::from_str::<Word<SessionState>>("\"napping\"").is_err());
        let o: OpenWord<SessionState> = serde_json::from_str("\"napping\"").unwrap();
        assert_eq!(o, OpenWord::Unknown("napping".into()));
        assert_eq!(serde_json::to_string(&o).unwrap(), "\"napping\"");
        assert_eq!(type_name("session_word"), "SessionWord");
    }
}
