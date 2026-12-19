//! One wire shape for every document (#50).
//!
//! serde's derived `Deserialize` also takes a struct from a JSON array (its
//! fields in order) and a unit enum variant from a map (`{"zstd": null}`).
//! Another implementation reading the same documents wouldn't, so the engine
//! pins the shape: a struct must be a JSON object and an enum a JSON string.
//! [`Strict`] wraps serde_json's streaming deserializer and passes that rule
//! down to every nested value, so a document is still read in one pass, with
//! the derive's own unknown and duplicate field checks.

use std::fmt;

use serde::de::value::{BorrowedStrDeserializer, StrDeserializer, StringDeserializer};
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess,
    Unexpected, Visitor,
};

/// Reads `bytes` as one `T`, with the shape pinned and nothing after it.
pub(crate) fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = T::deserialize(Strict(&mut de))?;
    de.end()?;
    Ok(value)
}

/// A deserializer that refuses an array for a struct and anything but a
/// string for an enum, here and in every value under it.
struct Strict<D>(D);

/// What the caller asked for, so the visitor knows what to refuse.
#[derive(Clone, Copy)]
enum Want {
    Any,
    Struct,
}

struct Wrap<V> {
    inner: V,
    want: Want,
}

struct Seed<S>(S);

struct Seq<A>(A);

struct Map<A>(A);

/// Accepts only a string and hands it to the enum's visitor as a unit variant.
struct EnumFromStr<V>(V);

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for Seed<S> {
    type Value = S::Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<S::Value, D::Error> {
        self.0.deserialize(Strict(d))
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for Seq<A> {
    type Error = A::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, A::Error> {
        self.0.next_element_seed(Seed(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Map<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        self.0.next_key_seed(Seed(seed))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        self.0.next_value_seed(Seed(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

macro_rules! forward_scalar {
    ($($visit:ident($ty:ty)),* $(,)?) => {
        $(
            fn $visit<E: de::Error>(self, v: $ty) -> Result<V::Value, E> {
                self.inner.$visit(v)
            }
        )*
    };
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Wrap<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.expecting(f)
    }

    forward_scalar!(
        visit_bool(bool),
        visit_i64(i64),
        visit_u64(u64),
        visit_i128(i128),
        visit_u128(u128),
        visit_f64(f64),
        visit_str(&str),
        visit_borrowed_str(&'de str),
        visit_string(String),
        visit_bytes(&[u8]),
        visit_borrowed_bytes(&'de [u8]),
        visit_byte_buf(Vec<u8>),
    );

    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.inner.visit_none()
    }

    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.inner.visit_unit()
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.inner.visit_some(Strict(d))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.inner.visit_newtype_struct(Strict(d))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<V::Value, A::Error> {
        match self.want {
            Want::Struct => Err(A::Error::invalid_type(Unexpected::Seq, &self)),
            Want::Any => self.inner.visit_seq(Seq(seq)),
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<V::Value, A::Error> {
        self.inner.visit_map(Map(map))
    }

    fn visit_enum<A: de::EnumAccess<'de>>(self, _data: A) -> Result<V::Value, A::Error> {
        Err(A::Error::invalid_type(Unexpected::Enum, &self))
    }
}

impl<'de, V: Visitor<'de>> Visitor<'de> for EnumFromStr<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }

    fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<V::Value, E> {
        self.0.visit_enum(BorrowedStrDeserializer::<E>::new(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<V::Value, E> {
        self.0.visit_enum(StrDeserializer::<E>::new(v))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<V::Value, E> {
        self.0.visit_enum(StringDeserializer::<E>::new(v))
    }
}

macro_rules! forward_wrapped {
    ($($method:ident),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
                self.0.$method(Wrap { inner: visitor, want: Want::Any })
            }
        )*
    };
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for Strict<D> {
    type Error = D::Error;

    forward_wrapped!(
        deserialize_any,
        deserialize_bool,
        deserialize_i8,
        deserialize_i16,
        deserialize_i32,
        deserialize_i64,
        deserialize_i128,
        deserialize_u8,
        deserialize_u16,
        deserialize_u32,
        deserialize_u64,
        deserialize_u128,
        deserialize_f32,
        deserialize_f64,
        deserialize_char,
        deserialize_str,
        deserialize_string,
        deserialize_bytes,
        deserialize_byte_buf,
        deserialize_option,
        deserialize_unit,
        deserialize_seq,
        deserialize_map,
        deserialize_identifier,
    );

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit_struct(
            name,
            Wrap {
                inner: visitor,
                want: Want::Any,
            },
        )
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_newtype_struct(
            name,
            Wrap {
                inner: visitor,
                want: Want::Any,
            },
        )
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple(
            len,
            Wrap {
                inner: visitor,
                want: Want::Any,
            },
        )
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple_struct(
            name,
            len,
            Wrap {
                inner: visitor,
                want: Want::Any,
            },
        )
    }

    /// A struct is a JSON object, never an array of its fields.
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_map(Wrap {
            inner: visitor,
            want: Want::Struct,
        })
    }

    /// An enum is a JSON string naming a unit variant, never a map.
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_str(EnumFromStr(visitor))
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_ignored_any(visitor)
    }

    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Outer {
        inner: Inner,
        list: Vec<Inner>,
        kind: Kind,
        #[serde(default)]
        maybe: Option<Inner>,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Inner {
        n: u64,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Kind {
        Raw,
        Zstd,
    }

    fn read(json: &str) -> Result<Outer, serde_json::Error> {
        from_slice(json.as_bytes())
    }

    #[test]
    fn reads_the_pinned_shape() {
        assert_eq!(
            read(r#"{"inner": {"n": 1}, "list": [{"n": 2}], "kind": "zstd", "maybe": {"n": 3}}"#)
                .unwrap(),
            Outer {
                inner: Inner { n: 1 },
                list: vec![Inner { n: 2 }],
                kind: Kind::Zstd,
                maybe: Some(Inner { n: 3 }),
            }
        );
        assert_eq!(
            read(r#"{"inner": {"n": 1}, "list": [], "kind": "raw", "maybe": null}"#)
                .unwrap()
                .maybe,
            None
        );
    }

    #[test]
    fn refuses_a_struct_given_as_an_array_at_any_depth() {
        for json in [
            r#"[{"n": 1}, [], "raw"]"#,
            r#"{"inner": [1], "list": [], "kind": "raw"}"#,
            r#"{"inner": {"n": 1}, "list": [[2]], "kind": "raw"}"#,
            r#"{"inner": {"n": 1}, "list": [], "kind": "raw", "maybe": [3]}"#,
        ] {
            assert!(read(json).is_err(), "{json}");
        }
    }

    #[test]
    fn refuses_an_enum_given_as_a_map() {
        for json in [
            r#"{"inner": {"n": 1}, "list": [], "kind": {"raw": null}}"#,
            r#"{"inner": {"n": 1}, "list": [], "kind": {"raw": []}}"#,
            r#"{"inner": {"n": 1}, "list": [], "kind": 0}"#,
            r#"{"inner": {"n": 1}, "list": [], "kind": "lzma"}"#,
        ] {
            assert!(read(json).is_err(), "{json}");
        }
    }

    #[test]
    fn keeps_the_derives_unknown_duplicate_and_trailing_checks() {
        for json in [
            r#"{"inner": {"n": 1, "m": 2}, "list": [], "kind": "raw"}"#,
            r#"{"inner": {"n": 1, "n": 2}, "list": [], "kind": "raw"}"#,
            r#"{"inner": {"n": 1}, "list": [], "kind": "raw"} x"#,
            r#"{"inner": {"n": 1}, "list": [], "kind": "raw"}{}"#,
        ] {
            assert!(read(json).is_err(), "{json}");
        }
    }
}
