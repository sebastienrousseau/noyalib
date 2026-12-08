//! Source context for typed deserialization and `Spanned<T>` locations.

// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

use crate::error::Location;
use crate::prelude::*;
#[cfg(not(feature = "std"))]
use alloc::rc::Rc;
#[cfg(not(feature = "std"))]
use core::cell::Cell;
use core::cell::OnceCell;
#[cfg(feature = "std")]
use core::cell::RefCell;
#[cfg(feature = "std")]
use std::rc::Rc;

use crate::prelude::FxHashMap;

use crate::value::Value;

/// Parallel tree of source spans, built alongside `Value` during loading.
///
/// Built for typed AST fallback and typed document streams on every target.
/// Untyped `no_std` document loads and the `Value` fast path remain span-free.
#[derive(Debug, Clone)]
pub(crate) enum SpanTree {
    /// A leaf node (scalar, alias, null).
    Leaf(usize, usize),
    /// A sequence with its own span and per-element span trees.
    Sequence {
        start: usize,
        end: usize,
        items: Vec<Self>,
    },
    /// A mapping with its own span and per-entry (key-span, value-tree) pairs.
    Mapping {
        start: usize,
        end: usize,
        entries: Vec<((usize, usize), Self)>,
    },
    /// An alias reference (`*name`) resolved *through* to its anchor's
    /// definition tree (issue #149): the wrapped tree is the anchor's, so a
    /// read here yields the anchor's value span. `at` is the `*name`
    /// token's own span, the one site a write may touch: replacing the
    /// reference edits only the addressed entry, while splicing the
    /// resolved span would rewrite the anchor's bytes (a different key),
    /// which the write paths refuse for every segment that resolves
    /// *through* the alias.
    Alias {
        /// The `*name` token's own byte span.
        at: (usize, usize),
        /// The anchor's tree, substituted at this site.
        target: Box<Self>,
    },
}

/// Holds the span map and source string for the current deserialization.
#[derive(Debug)]
pub struct SpanContext {
    /// Maps `&Value` pointer address → `(start_byte, end_byte)`.
    pub spans: FxHashMap<usize, (usize, usize)>,
    /// The original source string (for `Location::from_index`).
    pub source: Arc<str>,
    /// Line and character index over `source`, built on first use and
    /// shared by every context over the same source.
    lines: SharedLineIndex,
    /// Plain mapping keys that resolve to a null, bool or number (`1`,
    /// `0x1F` stored as "31", `~` stored as "null"), by the key's
    /// address in the value tree, to the source range of the key as
    /// written. A string target reads the written text and any other
    /// target the resolved scalar, as on the streaming path.
    key_texts: FxHashMap<usize, (usize, usize)>,
    /// A failed node belongs to this deserialization on alloc-only targets.
    #[cfg(not(feature = "std"))]
    error_node: Cell<Option<usize>>,
}

/// A lazily built [`LineIndex`], shareable between the span contexts of
/// one multi-document source so the index is built once per source.
pub(crate) type SharedLineIndex = Rc<OnceCell<LineIndex>>;

impl SpanContext {
    /// A context over `source` with its own line index. Contexts are
    /// built by the span-tracking loaders.
    pub(crate) fn new(spans: FxHashMap<usize, (usize, usize)>, source: Arc<str>) -> Self {
        Self::with_lines(spans, source, SharedLineIndex::default())
    }

    /// A context whose line index is shared with other contexts over
    /// the same `source`.
    pub(crate) fn with_lines(
        spans: FxHashMap<usize, (usize, usize)>,
        source: Arc<str>,
        lines: SharedLineIndex,
    ) -> Self {
        Self {
            spans,
            source,
            lines,
            key_texts: FxHashMap::default(),
            #[cfg(not(feature = "std"))]
            error_node: Cell::new(None),
        }
    }

    /// Record the node whose typed error just acquired a source location.
    pub(crate) fn record_error_node(&self, addr: usize) {
        #[cfg(feature = "std")]
        tls::ERROR_NODE.with(|cell| cell.set(Some(addr)));
        #[cfg(not(feature = "std"))]
        self.error_node.set(Some(addr));
    }

    /// Consume the failed node, including when an untagged probe succeeded.
    pub(crate) fn take_error_node(&self) -> Option<usize> {
        #[cfg(feature = "std")]
        {
            tls::ERROR_NODE.with(core::cell::Cell::take)
        }
        #[cfg(not(feature = "std"))]
        {
            self.error_node.take()
        }
    }

    /// Record, for every mapping in `value`, the written text of each
    /// plain null, bool or number key; see [`Self::key_text`].
    pub(crate) fn with_key_texts(mut self, value: &Value, tree: &SpanTree) -> Self {
        walk_keys(value, tree, &self.source, &mut self.key_texts);
        self
    }

    /// The source text of `key` when it is a plain null, bool or number
    /// scalar, borrowed from the context's source. `None` for a string
    /// key, quoted or plain.
    pub(crate) fn key_text(&self, key: &String) -> Option<&str> {
        let addr = core::ptr::from_ref(key) as usize;
        let &(start, end) = self.key_texts.get(&addr)?;
        self.source.get(start..end)
    }

    /// The [`Location`] of byte `index` in the source; equal to
    /// [`Location::from_index`] but answered from the index, so each
    /// call costs a binary search instead of a scan from byte 0.
    pub(crate) fn location(&self, index: usize) -> Location {
        self.lines
            .get_or_init(|| LineIndex::new(&self.source))
            .location(self.source.as_bytes(), index)
    }
}

/// Byte positions of every line start, plus a running character count
/// sampled every [`LineIndex::STRIDE`] bytes. Together they answer a
/// line/column query in `O(log lines + STRIDE)`.
#[derive(Debug)]
pub(crate) struct LineIndex {
    line_starts: Vec<usize>,
    /// `chars_at[k]` is the number of characters in the first
    /// `k * STRIDE` bytes of the source.
    chars_at: Vec<usize>,
}

impl LineIndex {
    /// Sampling interval of the character count. Small, so a column on
    /// a long line costs a short scan; the samples take one `usize` per
    /// `STRIDE` bytes of source.
    const STRIDE: usize = 128;

    pub(crate) fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = vec![0];
        line_starts.extend(
            bytes
                .iter()
                .enumerate()
                .filter(|&(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        );
        let mut chars_at = Vec::with_capacity(bytes.len() / Self::STRIDE + 2);
        let mut chars = 0;
        chars_at.push(0);
        for chunk in bytes.chunks(Self::STRIDE) {
            chars += count_chars(chunk);
            chars_at.push(chars);
        }
        Self {
            line_starts,
            chars_at,
        }
    }

    /// Characters wholly or partly in `bytes[..pos]`, `pos` clamped to
    /// the source length.
    fn chars_before(&self, bytes: &[u8], pos: usize) -> usize {
        let pos = pos.min(bytes.len());
        let block = pos / Self::STRIDE;
        self.chars_at[block] + count_chars(&bytes[block * Self::STRIDE..pos])
    }

    /// Same result as [`Location::from_index`] over the indexed source.
    pub(crate) fn location(&self, bytes: &[u8], index: usize) -> Location {
        // Line starts at or before `index`: one per newline before it,
        // plus the start of the source.
        let line = self.line_starts.partition_point(|&start| start <= index);
        let line_start = self.line_starts[line - 1];
        let end = index.min(bytes.len());
        let column = if end - line_start <= Self::STRIDE {
            1 + count_chars(&bytes[line_start..end])
        } else {
            1 + self.chars_before(bytes, end) - self.chars_before(bytes, line_start)
        };
        Location::new(line, column, index)
    }
}

/// Characters beginning in `bytes`: every byte that is not a UTF-8
/// continuation byte.
fn count_chars(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b & 0xC0 != 0x80).count()
}

// Thread-local storage requires `std::thread` and is unavailable under
// `#![no_std]`. The TLS-backed `SpanContextGuard` and `set_span_context`
// helpers wire `Spanned<T>` deserialization via a shared context, so
// they are only compiled with the `std` feature. The `SpanTree` data
// structure and `build_span_map` walker above are alloc-only and stay
// available everywhere.
#[cfg(feature = "std")]
mod tls {
    use super::{RefCell, SpanContext};
    use core::cell::Cell;

    thread_local! {
        pub(super) static SPAN_CONTEXT: RefCell<Option<SpanContext>> = const { RefCell::new(None) };
        /// Address of the `Value` node whose typed rejection
        /// `Deserializer::wrap_err` most recently located (refs #353).
        /// `from_str` reads it after a failed deserialize to derive the
        /// field path (`server.port`) by walking the root value; a
        /// success consumes and discards it, so a rejection swallowed
        /// mid-parse (untagged-enum probing) cannot leak into the next
        /// document's error.
        pub(super) static ERROR_NODE: Cell<Option<usize>> = const { Cell::new(None) };
    }
}

/// RAII guard that owns the span context and clears the thread-local on
/// drop. Holding the guard keeps the context alive so callers can borrow
/// it via [`SpanContextGuard::as_ref`] without cloning the span map.
#[cfg(feature = "std")]
pub(crate) struct SpanContextGuard {
    ctx: SpanContext,
}

#[cfg(feature = "std")]
impl SpanContextGuard {
    pub(crate) fn as_ref(&self) -> &SpanContext {
        &self.ctx
    }
}

#[cfg(feature = "std")]
impl Drop for SpanContextGuard {
    fn drop(&mut self) {
        tls::SPAN_CONTEXT.with(|cell| {
            *cell.borrow_mut() = None;
        });
        // A rejection created and then swallowed during this parse
        // (untagged-enum probing that ultimately succeeded) must not
        // survive into the next parse's error handling.
        tls::ERROR_NODE.with(|cell| cell.set(None));
    }
}

/// Install a thread-local span context. Returns an RAII guard that owns
/// the context and clears the thread-local on drop. The thread-local
/// stores only the source `Arc<str>` (the hot lookup path consults the
/// guard's `SpanContext` directly, avoiding a map clone per parse).
#[cfg(feature = "std")]
pub(crate) fn set_span_context(ctx: SpanContext) -> SpanContextGuard {
    let thread_local_ctx = SpanContext::with_lines(
        FxHashMap::default(),
        Arc::clone(&ctx.source),
        Rc::clone(&ctx.lines),
    );
    tls::SPAN_CONTEXT.with(|cell| {
        *cell.borrow_mut() = Some(thread_local_ctx);
    });
    SpanContextGuard { ctx }
}

/// Walk a `Value` tree and a `SpanTree` in lockstep, collecting pointer → span
/// mappings.
pub(crate) fn build_span_map(value: &Value, tree: &SpanTree) -> FxHashMap<usize, (usize, usize)> {
    let mut map = FxHashMap::default();
    walk(value, tree, &mut map);
    map
}

/// Source bytes that scalar string coercion can restore beyond the
/// resolved value's allocation. Charge them before expanding aliases.
pub(crate) fn scalar_source_bytes(value: &Value, tree: &SpanTree) -> usize {
    let mut bytes = 0usize;
    let mut pending = vec![(value, tree)];
    while let Some((value, tree)) = pending.pop() {
        match (value, tree) {
            (Value::Tagged(tagged), _) => pending.push((tagged.value(), tree)),
            (_, SpanTree::Alias { target, .. }) => pending.push((value, target)),
            (Value::Bool(_) | Value::Null | Value::Number(_), SpanTree::Leaf(start, end)) => {
                bytes = bytes.saturating_add(end.saturating_sub(*start));
            }
            (Value::Sequence(values), SpanTree::Sequence { items, .. }) => {
                pending.extend(values.iter().zip(items));
            }
            (Value::Mapping(mapping), SpanTree::Mapping { entries, .. }) => {
                pending.extend(mapping.values().zip(entries.iter().map(|(_, tree)| tree)));
            }
            _ => {}
        }
    }
    bytes
}

fn walk(value: &Value, tree: &SpanTree, map: &mut FxHashMap<usize, (usize, usize)>) {
    if let Value::Tagged(tagged) = value {
        walk(tagged.value(), tree, map);
    }
    // Walk the tree in DFS order to build the pointer → span map.
    let p: *const Value = value;
    let ptr = p as usize;
    match tree {
        SpanTree::Leaf(start, end) => {
            let _ = map.insert(ptr, (*start, *end));
        }
        SpanTree::Sequence { start, end, items } => {
            let _ = map.insert(ptr, (*start, *end));
            if let Value::Sequence(seq) = value {
                for (v, t) in seq.iter().zip(items.iter()) {
                    walk(v, t, map);
                }
            }
        }
        SpanTree::Mapping {
            start,
            end,
            entries,
        } => {
            let _ = map.insert(ptr, (*start, *end));
            if let Value::Mapping(mapping) = value {
                // Mapping entries are in insertion order (IndexMap), matching SpanTree order.
                for ((_, v), (_, vt)) in mapping.iter().zip(entries.iter()) {
                    walk(v, vt, map);
                }
            }
        }
        // An alias site maps to the anchor's spans; walk through it.
        SpanTree::Alias { target, .. } => walk(value, target, map),
    }
}

/// Walk `value` and `tree` together, recording each mapping key written
/// as a plain null, bool or number scalar.
fn walk_keys(
    value: &Value,
    tree: &SpanTree,
    source: &str,
    out: &mut FxHashMap<usize, (usize, usize)>,
) {
    match (value, tree) {
        (Value::Sequence(seq), SpanTree::Sequence { items, .. }) => {
            for (v, t) in seq.iter().zip(items) {
                walk_keys(v, t, source, out);
            }
        }
        (Value::Mapping(mapping), SpanTree::Mapping { entries, .. }) => {
            for ((k, v), &((start, end), ref vt)) in mapping.iter().zip(entries) {
                let written = source.get(start..end);
                // An omitted scalar may still carry an anchor. Its span
                // deliberately includes that property for diagnostics, but
                // a typed string key reads the empty scalar, not "null".
                let anchored_empty = k == "null"
                    && written.is_some_and(|text| {
                        text.strip_prefix('&').is_some_and(|name| {
                            !name.is_empty() && !name.contains([' ', '\t', '\n', '\r'])
                        })
                    });
                if anchored_empty {
                    let _ = out.insert(core::ptr::from_ref(k) as usize, (end, end));
                } else if let Some((offset, written)) = written.map(written_key_text)
                    && is_plain_scalar_key(k, written)
                {
                    // Keep consumed separation and an anchor property out
                    // of typed key text without changing diagnostic spans.
                    let start = start + offset;
                    let _ = out.insert(
                        core::ptr::from_ref(k) as usize,
                        (start, start + written.len()),
                    );
                }
                walk_keys(v, vt, source, out);
            }
        }
        (Value::Tagged(t), _) => walk_keys(t.value(), tree, source, out),
        (_, SpanTree::Alias { target, .. }) => walk_keys(value, target, source, out),
        _ => {}
    }
}

/// The scalar text of a key span and its offset in that span. Plain
/// spans may include consumed trailing separation, and a key's span
/// starts at its properties: an `&name` anchor (found by fuzz_diff on
/// `{!,&d\n~}`) or a tag (`{!!float 0}`), in either order, each
/// possibly followed by a comment line. Properties name or type the
/// node without changing its text.
fn written_key_text(text: &str) -> (usize, &str) {
    const SEPARATION: [char; 4] = [' ', '\t', '\n', '\r'];
    let text = text.trim_end_matches(SEPARATION);
    let mut scalar = text;
    loop {
        let rest = match scalar.as_bytes().first() {
            Some(b'&' | b'!') => scalar.find(SEPARATION).map_or("", |at| &scalar[at..]),
            // A comment may follow a property (`&a # note` then the key).
            Some(b'#') if scalar.len() < text.len() => match scalar.find(['\n', '\r']) {
                Some(at) => &scalar[at..],
                None => break,
            },
            _ => break,
        };
        scalar = rest.trim_start_matches(SEPARATION);
    }
    (text.len() - scalar.len(), scalar)
}

/// True when `written` is a bare plain scalar the loader stored as the
/// canonical spelling `key` of a null, bool or number, once its
/// properties are skipped. Quoted, aliased and multi-line keys never
/// qualify: their text is a string.
fn is_plain_scalar_key(key: &str, written: &str) -> bool {
    let canonical_scalar = matches!(key, "null" | "true" | "false" | "nan" | "inf" | "-inf")
        || key.parse::<i64>().is_ok()
        || key.parse::<u64>().is_ok()
        || key.parse::<f64>().is_ok();
    let bare = written.is_empty()
        || (written.trim() == written
            && !written.contains(['\n', '\r', '#'])
            && !written.starts_with(['\'', '"', '!', '&', '*', '|', '>', '%', '@', '`', '[', '{']));
    canonical_scalar && bare && (!written.is_empty() || key == "null")
}

#[cfg(all(test, feature = "std"))]
mod line_index_tests {
    use super::*;

    #[test]
    fn line_index_matches_from_index_everywhere() {
        let filler = "x".repeat(LineIndex::STRIDE + 7);
        let sources = [
            String::new(),
            "a".to_string(),
            "a: 1\nb: 2\n".to_string(),
            "\n\n\nx".to_string(),
            "é: ü\n  - 日本\r\nend 🦀\n".to_string(),
            format!("k: {filler}é\n{filler}\n🦀{filler}"),
        ];
        for source in &sources {
            let index = LineIndex::new(source);
            for i in 0..=source.len() + 2 {
                assert_eq!(
                    index.location(source.as_bytes(), i),
                    Location::from_index(source, i),
                    "source {source:?} index {i}"
                );
            }
        }
    }

    #[test]
    fn contexts_share_one_index() {
        let source: Arc<str> = "a: 1\n".into();
        let lines = SharedLineIndex::default();
        let first = SpanContext::with_lines(FxHashMap::default(), source.clone(), lines.clone());
        let second = SpanContext::with_lines(FxHashMap::default(), source, lines.clone());
        assert_eq!(first.location(3).line(), 1);
        assert!(lines.get().is_some());
        assert_eq!(second.location(5).line(), 2);
    }
}
