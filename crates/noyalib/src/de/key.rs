// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Map keys on the AST path, read the way the streaming path reads them.
//!
//! The loader stores every mapping key as a `String`, so a plain key
//! such as `1`, `true` or `~` reaches the typed deserializer as text.
//! The streaming path reads the same key with the full scalar
//! deserializer: a string target receives the text as written, and
//! every other target receives the resolved scalar. Handing the AST
//! path's key to serde as a bare string made a `u32`, `bool` or
//! `Option` key fail there while the streaming path accepted it, so the
//! result depended on whether a policy, an include or a tag elsewhere
//! in the document routed the parse through the AST.
//!
//! [`TypedKeyDeserializer`] closes that gap. A key the span context
//! marks as a plain null, bool or number scalar resolves to it; every
//! other key is text, which an `Option` target reads as `Some`.

use serde_core::de::{IntoDeserializer as _, Visitor};

use crate::error::{Error, Result};

/// The scalar a plain key resolves to, recovered from the loader's
/// canonical spelling of it (see `value_to_key_string`).
enum KeyScalar {
    Null,
    Bool(bool),
    Int(i64),
    #[cfg(feature = "lossless-u64")]
    Uint(u64),
    Float(f64),
    Text,
}

impl KeyScalar {
    fn resolve(canonical: &str) -> Self {
        match canonical {
            "null" => return Self::Null,
            "true" => return Self::Bool(true),
            "false" => return Self::Bool(false),
            _ => {}
        }
        if let Ok(n) = canonical.parse::<i64>() {
            return Self::Int(n);
        }
        #[cfg(feature = "lossless-u64")]
        if let Ok(n) = canonical.parse::<u64>() {
            return Self::Uint(n);
        }
        // `f64::from_str` also reads the loader's `nan`, `inf` and `-inf`.
        canonical.parse::<f64>().map_or(Self::Text, Self::Float)
    }
}

/// Deserializes one plain scalar map key: as written for string,
/// identifier and enum targets, as its resolved scalar for the rest.
pub(crate) struct TypedKeyDeserializer<'de> {
    /// The key as written in the source.
    written: &'de str,
    /// The loader's canonical spelling of a plain scalar key; `None`
    /// for a string key.
    canonical: Option<&'de str>,
}

impl<'de> TypedKeyDeserializer<'de> {
    /// A plain null, bool or number key: `written` as in the source,
    /// `canonical` as the loader stored it.
    pub(crate) fn scalar(written: &'de str, canonical: &'de str) -> Self {
        Self {
            written,
            canonical: Some(canonical),
        }
    }

    /// A string key, read as text by every target.
    pub(crate) fn text(text: &'de str) -> Self {
        Self {
            written: text,
            canonical: None,
        }
    }

    fn resolve(&self) -> KeyScalar {
        self.canonical.map_or(KeyScalar::Text, KeyScalar::resolve)
    }
}

impl<'de> serde_core::Deserializer<'de> for TypedKeyDeserializer<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.resolve() {
            KeyScalar::Null => visitor.visit_none(),
            KeyScalar::Bool(b) => visitor.visit_bool(b),
            KeyScalar::Int(n) => visitor.visit_i64(n),
            #[cfg(feature = "lossless-u64")]
            KeyScalar::Uint(n) => visitor.visit_u64(n),
            KeyScalar::Float(f) => visitor.visit_f64(f),
            KeyScalar::Text => visitor.visit_borrowed_str(self.written),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.resolve() {
            KeyScalar::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.written)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.written)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.written)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.written)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.written)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.written)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        let variant: serde_core::de::value::StrDeserializer<'de, Error> =
            self.written.into_deserializer();
        visitor.visit_enum(variant)
    }

    serde_core::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64
        unit unit_struct seq tuple tuple_struct map struct ignored_any
    }
}
