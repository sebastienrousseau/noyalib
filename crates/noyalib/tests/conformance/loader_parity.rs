// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Differential oracle for the three loaders (PLAN.md A2).
//!
//! Every input in the YAML Test Suite and the retained fuzz
//! regressions is read through the three public paths that pick a
//! loader:
//!
//! - **stream**: `from_str::<Mirror>` with the default config, which
//!   tries the streaming deserialiser first;
//! - **span**: the same call with a no-op policy installed, which
//!   forces the span-full AST loader;
//! - **nospan**: `from_str::<Value>`, which takes the span-free
//!   loader.
//!
//! Like operations are compared. `stream` and `span` both deserialize
//! into `Mirror`, a plain `deserialize_any` sink, so they are compared
//! as a generic Serde target sees them. `nospan` builds a `Value`, whose
//! mapping keys are strings by design, so it is compared with the
//! span-full loader's own `Value` (`load_all`, when the input holds
//! exactly one document). Two results agree when both succeed with the
//! same value, compared through `Debug` so that order and NaN count, or
//! both fail with the same error kind.
//!
//! Known divergences are listed in `loader_parity.baseline` with the
//! paths that disagree. A new divergence fails; so does a listed one
//! that no longer diverges, so the list can only shrink.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use noyalib::policy::Policy;
use noyalib::{ParserConfig, Value, from_str, from_str_with_config, load_all};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use super::official_suite::{decode_test_suite_markers, load_test_suite};

/// What a generic Serde target observes.
#[derive(Debug, Clone)]
enum Mirror {
    Unit,
    Bool(bool),
    I64(i64),
    U64(u64),
    I128(i128),
    U128(u128),
    F64(f64),
    Str(String),
    Bytes(Vec<u8>),
    Seq(Vec<Self>),
    Map(Vec<(Self, Self)>),
    Some(Box<Self>),
    Newtype(Box<Self>),
}

impl PartialEq for Mirror {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // NaN equals NaN here: the paths must agree, not the float.
            (Self::F64(a), Self::F64(b)) => {
                a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
            }
            (Self::Unit, Self::Unit) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::U64(a), Self::U64(b)) => a == b,
            (Self::I128(a), Self::I128(b)) => a == b,
            (Self::U128(a), Self::U128(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::Seq(a), Self::Seq(b)) => a == b,
            (Self::Map(a), Self::Map(b)) => a == b,
            (Self::Some(a), Self::Some(b)) | (Self::Newtype(a), Self::Newtype(b)) => a == b,
            _ => false,
        }
    }
}

struct MirrorVisitor;

impl<'de> Visitor<'de> for MirrorVisitor {
    type Value = Mirror;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any value")
    }
    fn visit_unit<E>(self) -> Result<Mirror, E> {
        Ok(Mirror::Unit)
    }
    fn visit_none<E>(self) -> Result<Mirror, E> {
        Ok(Mirror::Unit)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Mirror, E> {
        Ok(Mirror::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Mirror, E> {
        Ok(Mirror::I64(v))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Mirror, E> {
        Ok(Mirror::U64(v))
    }
    fn visit_i128<E>(self, v: i128) -> Result<Mirror, E> {
        Ok(Mirror::I128(v))
    }
    fn visit_u128<E>(self, v: u128) -> Result<Mirror, E> {
        Ok(Mirror::U128(v))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Mirror, E> {
        Ok(Mirror::F64(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<Mirror, E> {
        Ok(Mirror::Str(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<Mirror, E> {
        Ok(Mirror::Str(v))
    }
    fn visit_bytes<E>(self, v: &[u8]) -> Result<Mirror, E> {
        Ok(Mirror::Bytes(v.to_vec()))
    }
    fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Mirror, E> {
        Ok(Mirror::Bytes(v))
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Mirror, D::Error> {
        Mirror::deserialize(d).map(|m| Mirror::Some(Box::new(m)))
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<Mirror, D::Error> {
        Mirror::deserialize(d).map(|m| Mirror::Newtype(Box::new(m)))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Mirror, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element()? {
            out.push(item);
        }
        Ok(Mirror::Seq(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Mirror, A::Error> {
        let mut out = Vec::new();
        while let Some(entry) = map.next_entry()? {
            out.push(entry);
        }
        Ok(Mirror::Map(out))
    }
    fn visit_enum<A: de::EnumAccess<'de>>(self, data: A) -> Result<Mirror, A::Error> {
        use de::VariantAccess as _;
        let (tag, variant): (Mirror, _) = data.variant()?;
        let inner: Mirror = variant.newtype_variant()?;
        Ok(Mirror::Map(vec![(tag, inner)]))
    }
}

impl<'de> Deserialize<'de> for Mirror {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(MirrorVisitor)
    }
}

/// A policy that accepts everything; installing it forces the
/// span-full AST loader without changing what is accepted.
#[derive(Debug)]
struct ForceAst;
impl Policy for ForceAst {}

/// A path's result: a value, or the kind of error it failed with.
#[derive(Debug, PartialEq)]
enum Outcome<T> {
    Ok(T),
    Err(String),
}

fn outcome<T>(res: noyalib::Result<T>) -> Outcome<T> {
    match res {
        Ok(v) => Outcome::Ok(v),
        Err(e) => Outcome::Err(format!("{:?}", e.kind())),
    }
}

/// A `Value` compared through `Debug`, so that key order and NaN count.
fn value_outcome(res: noyalib::Result<Value>) -> Outcome<String> {
    match outcome(res) {
        Outcome::Ok(v) => Outcome::Ok(format!("{v:?}")),
        Outcome::Err(kind) => Outcome::Err(kind),
    }
}

/// The span-full loader's `Value`, or `None` when the input does not
/// hold exactly one document (`from_str` reads exactly one).
fn span_value(src: &str) -> Option<Outcome<String>> {
    match load_all(src) {
        Err(e) => Some(Outcome::Err(format!("{:?}", e.kind()))),
        Ok(docs) => {
            let docs: Vec<_> = docs.collect();
            match <[_; 1]>::try_from(docs) {
                Ok([doc]) => Some(value_outcome(doc)),
                Err(_) => None,
            }
        }
    }
}

/// `(pair, left, right)` for each comparison that disagrees, rendered
/// for the report.
fn disagreements(src: &str) -> Vec<(&'static str, String, String)> {
    let span_cfg = ParserConfig::new().with_policy(ForceAst);
    let stream = outcome(from_str::<Mirror>(src));
    let span = outcome(from_str_with_config::<Mirror>(src, &span_cfg));
    let mut out = Vec::new();
    if stream != span {
        out.push(("stream!=span", format!("{stream:?}"), format!("{span:?}")));
    }
    if let Some(span) = span_value(src) {
        let nospan = value_outcome(from_str::<Value>(src));
        if span != nospan {
            out.push(("span!=nospan", format!("{span:?}"), format!("{nospan:?}")));
        }
    }
    out
}

/// Names the disagreeing pairs, e.g. `stream!=span`, or `None`.
fn divergence(src: &str) -> Option<String> {
    let pairs: Vec<_> = disagreements(src).into_iter().map(|(p, ..)| p).collect();
    (!pairs.is_empty()).then(|| pairs.join(","))
}

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `(label, source)` for every corpus input.
fn corpus() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let suite = manifest().join("tests").join("yaml-test-suite");
    let mut seen = BTreeSet::new();
    for case in load_test_suite(&suite) {
        // Several suite files hold more than one case under one id.
        let mut label = format!("suite/{}", case.id);
        let mut n = 1;
        while !seen.insert(label.clone()) {
            n += 1;
            label = format!("suite/{}#{n}", case.id);
        }
        out.push((label, decode_test_suite_markers(&case.yaml)));
    }
    // The retained fuzz inputs live beside the crate in the repository;
    // a packaged crate has only the suite.
    let regressions = manifest().join("../../fuzz/regressions");
    if regressions.is_dir() {
        collect_files(&regressions, &regressions, &mut out);
    }
    out
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("read corpus dir")
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if let Ok(src) = String::from_utf8(fs::read(&path).expect("read input")) {
            let rel = path.strip_prefix(root).unwrap().display().to_string();
            out.push((format!("fuzz/{rel}"), src));
        }
    }
}

fn baseline() -> BTreeSet<String> {
    let path = manifest().join("tests/conformance/loader_parity.baseline");
    fs::read_to_string(path)
        .expect("read loader_parity.baseline")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// The corpus still holds the suite and the fuzz regressions, and the
/// `Value` comparison runs on most of it.
fn assert_corpus_is_whole(corpus: &[(String, String)]) {
    let fuzz = corpus
        .iter()
        .filter(|(l, _)| l.starts_with("fuzz/"))
        .count();
    assert!(
        corpus.len() - fuzz > 350,
        "suite shrank to {} cases",
        corpus.len() - fuzz
    );
    let in_repo = manifest().join("../../fuzz/regressions").is_dir();
    assert!(
        !in_repo || fuzz > 300,
        "fuzz corpus shrank to {fuzz} inputs"
    );
    // Most inputs hold one document, so the Value comparison must run
    // on most of them; a parse that never compares proves nothing.
    let compared = corpus
        .iter()
        .filter(|(_, src)| span_value(src).is_some())
        .count();
    assert!(
        compared * 10 >= corpus.len() * 8,
        "only {compared} Value comparisons ran"
    );
}

/// `LOADER_PARITY_SHOW=label,label` prints each listed input and every
/// pair of loaders that disagree on it.
fn show_requested(corpus: &[(String, String)]) {
    let Some(want) = std::env::var_os("LOADER_PARITY_SHOW") else {
        return;
    };
    let want = want.to_string_lossy().into_owned();
    for (label, src) in corpus
        .iter()
        .filter(|(l, _)| want.split(',').any(|w| l == w))
    {
        println!("== {label}\n{src:?}");
        for (pair, left, right) in disagreements(src) {
            println!("  {pair}\n    {left}\n    {right}");
        }
    }
}

#[test]
fn three_loaders_agree_on_the_corpus() {
    let corpus = corpus();
    assert_corpus_is_whole(&corpus);
    let found: BTreeSet<String> = corpus
        .iter()
        .filter_map(|(label, src)| divergence(src).map(|d| format!("{label} {d}")))
        .collect();
    show_requested(&corpus);
    let known = baseline();
    let new: Vec<_> = found.difference(&known).collect();
    let fixed: Vec<_> = known.difference(&found).collect();
    if std::env::var_os("LOADER_PARITY_UPDATE").is_some() {
        for line in &found {
            println!("{line}");
        }
    }
    assert!(
        new.is_empty() && fixed.is_empty(),
        "{} inputs checked, {} diverge.\nNew divergences (fix, or list with a reason):\n  {}\n\
         Listed but no longer diverging (remove from the baseline):\n  {}",
        corpus.len(),
        found.len(),
        new.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n  "),
        fixed
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n  "),
    );
}

#[test]
fn oracle_detects_a_divergence() {
    // The oracle must be able to fail: outcomes that differ only in
    // error kind, in numeric type or in key order are not equal.
    let ok = |m: Mirror| outcome::<Mirror>(Ok(m));
    assert_ne!(
        Outcome::<Mirror>::Err("Parse".into()),
        Outcome::Err("DuplicateKey".into())
    );
    assert_ne!(ok(Mirror::I64(1)), ok(Mirror::U64(1)));
    assert_ne!(ok(Mirror::Str("1".into())), ok(Mirror::I64(1)));
    let (a, b) = (Mirror::Str("a".into()), Mirror::Str("b".into()));
    assert_ne!(
        ok(Mirror::Map(vec![
            (a.clone(), Mirror::Unit),
            (b.clone(), Mirror::Unit)
        ])),
        ok(Mirror::Map(vec![(b, Mirror::Unit), (a, Mirror::Unit)])),
    );
    // NaN compares equal to itself through `Debug`.
    assert_eq!(ok(Mirror::F64(f64::NAN)), ok(Mirror::F64(f64::NAN)));
    // An input the three paths read alike is not reported.
    assert_eq!(divergence("a: [1, 2.5, true, ~, x]\n"), None);
}
