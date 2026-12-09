// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! `Value` targets give the same tree through every entry point.
//!
//! `from_str::<Value>` skips the span tree and the serde re-walk: the
//! loaded document is already the answer. `load_all_as::<Value>` must
//! return exactly what that path and `load_all` return, under every
//! configuration, so that choosing an entry point never changes the
//! data.

#![allow(missing_docs)]

use std::sync::Arc;

use noyalib::policy::{Policy, PolicyEvent, PolicyEventKind};
use noyalib::{
    MergeKeyPolicy, ParserConfig, TagRegistry, Value, from_str_with_config,
    load_all_as_with_config, load_all_with_config,
};

/// Single documents that exercise tags, `!!binary`, merges, anchors,
/// typed and quoted keys, nulls, numbers and block scalars.
const DOCS: &[&str] = &[
    "a: 1\nb: [x, y]\nc: {d: e}\n",
    "base: &b {x: 1, y: 2}\nderived:\n  <<: *b\n  y: 3\n",
    "bin: !!binary aGVsbG8=\nstr: !!str 12\ncustom: !thing {k: v}\n",
    "? [1, 2]\n: complex\n1: int\n\"1\": str\ntrue: bool\n~: null\n",
    "n: ~\ne:\nf: 1.5\ng: 0x1F\nh: -0\ni: 18446744073709551616\n",
    "lit: |\n  line 1\n  line 2\nfold: >-\n  a\n  b\n",
    "- &a [1, 2]\n- *a\n- !local x\n",
    "plain: yes\nquoted: 'no'\noct: 0o17\n",
    "url: http://${HOST}:${PORT}/\nunset: ${MISSING}\n",
    "",
    "# only a comment\n",
];

/// Rejects every sequence, so documents holding one fail.
#[derive(Debug)]
struct DenySequences;

impl Policy for DenySequences {
    fn check_event(&self, ev: PolicyEvent<'_>) -> noyalib::Result<()> {
        if ev.kind == PolicyEventKind::SequenceStart {
            return Err(noyalib::Error::Parse("sequences are not allowed".into()));
        }
        Ok(())
    }
}

/// Configurations whose options touch loading, post-processing
/// (properties, policies) or deserialization.
fn configs() -> Vec<(&'static str, ParserConfig)> {
    // Collected into whatever map `properties` takes on this target.
    let props = [("HOST", "localhost"), ("PORT", "8080")]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    vec![
        ("default", ParserConfig::new()),
        ("strict", ParserConfig::strict()),
        (
            "ignore_binary_tag_for_string",
            ParserConfig::new().ignore_binary_tag_for_string(true),
        ),
        (
            "plain_scalar_strings",
            ParserConfig::new().plain_scalar_strings(true),
        ),
        (
            "merge_as_ordinary",
            ParserConfig::new().merge_key_policy(MergeKeyPolicy::AsOrdinary),
        ),
        ("legacy_booleans", ParserConfig::new().legacy_booleans(true)),
        (
            "legacy_octal_numbers",
            ParserConfig::new().legacy_octal_numbers(true),
        ),
        (
            "properties",
            ParserConfig::new().properties(Arc::new(props)),
        ),
        ("policy", ParserConfig::new().with_policy(DenySequences)),
        (
            "tag_registry",
            ParserConfig::new()
                .tag_registry(Arc::new(TagRegistry::new().with("!thing").with("!local"))),
        ),
    ]
}

/// The outcome of one entry point, comparable across entry points:
/// the documents on success, the message on failure.
fn outcome<E: core::fmt::Display>(r: Result<Vec<Value>, E>) -> Result<Vec<Value>, String> {
    r.map_err(|e| e.to_string())
}

/// Whether `doc` holds no YAML content: only blank and comment lines.
fn is_blank(doc: &str) -> bool {
    doc.lines().all(|l| {
        let l = l.trim();
        l.is_empty() || l.starts_with('#')
    })
}

#[test]
fn load_all_as_value_matches_from_str_for_one_document() {
    for (name, config) in configs() {
        for doc in DOCS {
            let single = outcome(from_str_with_config::<Value>(doc, &config).map(|v| vec![v]));
            let all = outcome(load_all_as_with_config::<Value>(doc, &config));
            // A stream with no content is zero documents to `load_all_as`
            // and one null to `from_str`; every other input must agree
            // exactly.
            if is_blank(doc) && all == Ok(vec![]) && single == Ok(vec![Value::Null]) {
                continue;
            }
            assert_eq!(all, single, "config {name}, input {doc:?}");
        }
    }
}

#[test]
fn load_all_as_value_matches_load_all_for_a_stream() {
    let stream = DOCS.join("---\n");
    for (name, config) in configs() {
        let typed = outcome(load_all_as_with_config::<Value>(&stream, &config));
        let dom = outcome(
            load_all_with_config(&stream, &config)
                .and_then(|docs| docs.collect::<Result<Vec<_>, _>>()),
        );
        assert_eq!(typed, dom, "config {name}");
    }
}
