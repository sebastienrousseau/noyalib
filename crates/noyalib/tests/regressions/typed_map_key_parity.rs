// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Typed map keys read alike on the streaming and AST paths.
//!
//! The AST path handed every mapping key to serde as a string, so a
//! `u32`, `bool` or `Option` key that the streaming path accepted
//! failed there with `invalid type: string "1", expected u32`. Whether
//! the AST path ran depended on things unrelated to the key: an
//! installed policy, or a tag anywhere in the document. Found by the
//! three-loader oracle (`tests/conformance/loader_parity.rs`, suite
//! cases 2JQS, 6M2F, CFD4 and others).

use std::collections::BTreeMap;
use std::fmt::Debug;

use noyalib::policy::Policy;
use noyalib::{ParserConfig, from_str, from_str_with_config};
use serde::de::DeserializeOwned;

#[derive(Debug)]
struct AcceptAll;
impl Policy for AcceptAll {}

/// The streaming result, then the same document read through the AST
/// path, which an installed policy forces.
fn both_paths<T: DeserializeOwned + Debug + 'static>(body: &str) -> [String; 2] {
    let policy = ParserConfig::new().with_policy(AcceptAll);
    [
        format!("{:?}", from_str::<T>(body).map_err(|e| e.kind())),
        format!(
            "{:?}",
            from_str_with_config::<T>(body, &policy).map_err(|e| e.kind())
        ),
    ]
}

fn assert_agree<T: DeserializeOwned + Debug + 'static>(body: &str, expected: &str) {
    let [stream, ast] = both_paths::<T>(body);
    assert_eq!(stream, expected, "streaming path, {body:?}");
    assert_eq!(ast, expected, "AST path, {body:?}");
}

#[test]
fn integer_keys() {
    assert_agree::<BTreeMap<u32, String>>("1: a\n2: b\n", r#"Ok({1: "a", 2: "b"})"#);
    assert_agree::<BTreeMap<i64, String>>("-3: a\n0x1F: b\n", r#"Ok({-3: "a", 31: "b"})"#);
}

#[test]
fn bool_keys() {
    assert_agree::<BTreeMap<bool, u8>>("true: 1\nfalse: 0\n", "Ok({false: 0, true: 1})");
}

#[test]
fn option_keys() {
    assert_agree::<BTreeMap<Option<String>, String>>(
        "~: v\na: w\n",
        r#"Ok({None: "v", Some("a"): "w"})"#,
    );
    assert_agree::<BTreeMap<Option<u32>, String>>(
        ": v\n2: w\n",
        r#"Ok({None: "v", Some(2): "w"})"#,
    );
}

#[test]
fn string_keys_keep_the_written_text() {
    assert_agree::<BTreeMap<String, String>>(
        "~: a\n0x1F: b\n'1': c\n",
        r#"Ok({"0x1F": "b", "1": "c", "~": "a"})"#,
    );
}

#[test]
fn a_quoted_number_is_not_an_integer_key() {
    let [stream, ast] = both_paths::<BTreeMap<u32, String>>("\"1\": a\n");
    assert!(
        stream.starts_with("Err("),
        "streaming accepted a quoted key: {stream}"
    );
    assert_eq!(stream, ast);
}

#[test]
fn a_tag_elsewhere_does_not_change_typed_keys() {
    // The tag routes the whole document through the AST path.
    let src = "1: a\n2: b\nzz: !!str t\n";
    let parsed = from_str::<BTreeMap<u32, String>>(src);
    assert!(
        matches!(&parsed, Err(e) if format!("{e}").contains("zz")),
        "a non-integer key must still be refused: {parsed:?}"
    );
    let src = "1: !!str a\n2: b\n";
    assert_eq!(
        format!("{:?}", from_str::<BTreeMap<u32, String>>(src)),
        r#"Ok({1: "a", 2: "b"})"#
    );
}

/// The keys of a mapping read as `f64`, in document order. A map type
/// cannot hold float keys, so this collects them through `MapAccess`.
struct FloatKeys(Vec<f64>);

impl Debug for FloatKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FloatKeys").field(&self.0).finish()
    }
}

impl<'de> serde::Deserialize<'de> for FloatKeys {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = FloatKeys;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a mapping with float keys")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<FloatKeys, A::Error> {
                let mut keys = Vec::new();
                while let Some((k, serde::de::IgnoredAny)) = map.next_entry::<f64, _>()? {
                    keys.push(k);
                }
                Ok(FloatKeys(keys))
            }
        }
        d.deserialize_map(V)
    }
}

#[test]
fn float_keys_including_special_values() {
    assert_agree::<FloatKeys>(
        "1.5: a\n.inf: b\n-.inf: c\n.nan: d\n",
        "Ok(FloatKeys([1.5, inf, -inf, NaN]))",
    );
}
