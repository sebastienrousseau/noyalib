// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Typed multi-document loading behind `load_all_as`.

use crate::de::ParserConfig;
use crate::error::Result;
use crate::parser;
use crate::prelude::*;
use crate::span_context;

/// Load every document of `input` as a `T`.
pub(super) fn load_all_as<T>(
    input: &str,
    config: &ParserConfig,
    parse_config: &parser::ParseConfig,
) -> Result<Vec<T>>
where
    T: for<'de> serde_core::Deserialize<'de> + 'static,
{
    if crate::de::is_value_target::<T>() {
        load_all_values(input, config, parse_config)
    } else {
        load_all_as_spanned(input, config, parse_config)
    }
}

/// The multi-document twin of `from_str::<Value>`'s fast path: when
/// T == Value the loaded documents are the answer, so skip the
/// `SpanTree`s and the serde walk that would rebuild each one. The
/// downcast is the safe stdlib `Box<dyn Any>::downcast`; the caller
/// has proved T == Value with `is_value_target`.
fn load_all_values<T: 'static>(
    input: &str,
    config: &ParserConfig,
    parse_config: &parser::ParseConfig,
) -> Result<Vec<T>> {
    let mut docs = parser::parse_all_values(input, parse_config)?;
    for doc in &mut docs {
        crate::de::post_process_document(doc, config)?;
    }
    let boxed: Box<dyn core::any::Any> = Box::new(docs);
    let downcast: Box<Vec<T>> = boxed
        .downcast::<Vec<T>>()
        .expect("is_value_target proved T == Value");
    Ok(*downcast)
}

/// Retain source context for typed document loads, including alloc-only ones.
fn load_all_as_spanned<T>(
    input: &str,
    config: &ParserConfig,
    parse_config: &parser::ParseConfig,
) -> Result<Vec<T>>
where
    T: for<'de> serde_core::Deserialize<'de> + 'static,
{
    let mut pairs = parser::parse(input, parse_config)?;
    let mut results = Vec::with_capacity(pairs.len());
    let source: Arc<str> = input.into();
    let lines = span_context::SharedLineIndex::default();

    for (value, span_tree) in &mut pairs {
        crate::de::post_process_document(value, config)?;
        let spans = span_context::build_span_map(value, span_tree);
        let ctx = span_context::SpanContext::with_lines(spans, source.clone(), lines.clone())
            .with_key_texts(value, span_tree);
        let typed: T = crate::de::from_value_spanned_with_options(
            value,
            ctx,
            config.ignore_binary_tag_for_string,
            config.plain_scalar_strings,
        )?;
        results.push(typed);
    }

    Ok(results)
}
