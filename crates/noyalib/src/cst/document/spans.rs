// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Resolving a query path to the source span it occupies.

use super::*;

/// Advance past leading anchor (`&name`) / tag (`!Tag`, `!!str`) property
/// tokens and the whitespace between them, returning the index of the value
/// content proper. Value spans are widened leftward over these properties, so
/// callers inspecting the value's first byte must skip them first.
pub(super) fn skip_value_property_prefix(bytes: &[u8], mut start: usize, end: usize) -> usize {
    loop {
        while start < end && matches!(bytes[start], b' ' | b'\t') {
            start += 1;
        }
        if start < end && matches!(bytes[start], b'&' | b'!') {
            start += 1;
            while start < end && !matches!(bytes[start], b' ' | b'\t' | b'\n' | b'\r') {
                start += 1;
            }
        } else {
            return start;
        }
    }
}

/// The `(start, end)` bounds of a span tree, transparently unwrapping alias
/// indirection.
pub(super) fn span_tree_bounds(t: &SpanTree) -> (usize, usize) {
    match t {
        SpanTree::Leaf(s, e) => (*s, *e),
        SpanTree::Sequence { start, end, .. } | SpanTree::Mapping { start, end, .. } => {
            (*start, *end)
        }
        SpanTree::Alias { target, .. } => span_tree_bounds(target),
    }
}

/// Resolve `segments` to the `(value, span tree)` pair they address.
///
/// The span-tree twin of [`resolve_span`], for callers that need the
/// addressed node's *structure* rather than its span — the sole one today
/// is `mapping_insert_anchor`, which reads the target mapping's entries
/// directly instead of rebuilding a path string per key.
pub(super) fn resolve_tree<'a>(
    value: &'a Value,
    span_tree: &'a SpanTree,
    segments: &[QuerySegment],
) -> Option<(&'a Value, &'a SpanTree)> {
    if let SpanTree::Alias { target, .. } = span_tree {
        return resolve_tree(value, target, segments);
    }
    let Some((head, tail)) = segments.split_first() else {
        return Some((value, span_tree));
    };
    match (head, value, span_tree) {
        (QuerySegment::Key(k), Value::Mapping(m), SpanTree::Mapping { entries, .. }) => {
            // `m` (an IndexMap) preserves insertion order, matching the
            // parallel order in `entries` (see `span_context::walk`).
            for ((mk, mv), (_, child_tree)) in m.iter().zip(entries.iter()) {
                if mk == k {
                    return resolve_tree(mv, child_tree, tail);
                }
            }
            None
        }
        (QuerySegment::Index(i), Value::Sequence(seq), SpanTree::Sequence { items, .. }) => {
            resolve_tree(seq.get(*i)?, items.get(*i)?, tail)
        }
        _ => None,
    }
}

/// Resolve `segments` to a byte span in the typed cache. The returned `bool`
/// is `true` when resolution passed *through* an alias reference (the span
/// then belongs to the anchor, not the addressed key) — correct to return for
/// a read, but a write must refuse it.
/// A node's [`SpanTree`] span starts at its properties (`&anchor`,
/// `!tag`) since v0.0.30 — the span model anchors error locations at
/// the property, matching serde_yaml/libyaml marks. CST reads and
/// edits target the *content*: plain scalars can never begin with
/// `&` or `!` (indicator characters), so leading property tokens are
/// unambiguous and skipped here. A props-only node (an empty tagged
/// scalar) keeps its original span so implicit-null handling is
/// unchanged.
pub(super) fn content_start(source: &str, start: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        match bytes[i] {
            b'!' if i + 1 < end && bytes[i + 1] == b'<' => {
                while i < end && bytes[i] != b'>' {
                    i += 1;
                }
                if i < end {
                    i += 1;
                }
            }
            b'&' | b'!' => {
                while i < end && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
            _ => return i,
        }
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
    }
    start
}

/// How a span resolution met an alias, if it met one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AliasHit {
    /// No alias on the path.
    No,
    /// The addressed node itself is the alias reference; `at` is the
    /// `*name` token's own span, the one site a write may touch.
    Target {
        /// The token's byte span.
        at: (usize, usize),
    },
    /// The path resolved *through* an alias to bytes inside the anchor's
    /// value, which belong to a different key; writes refuse.
    Through,
}

/// Refuse a collection written over an alias token (`alias_target`).
///
/// The `*name` token is one leaf, so a scalar can replace it in place;
/// a collection grown there is not an in-place edit of the addressed
/// entry.
pub(super) fn refuse_collection_over_alias_token(path: &str, alias_target: bool) -> Result<()> {
    if !alias_target {
        return Ok(());
    }
    Err(Error::Parse(format!(
        "set_value: the value of `{path}` is an alias reference, and a \
         collection cannot replace the `*name` token in place; edit the \
         anchor definition, or `remove` the entry and insert the collection"
    )))
}

pub(super) fn resolve_span(
    value: &Value,
    span_tree: &SpanTree,
    segments: &[QuerySegment],
) -> Option<((usize, usize), AliasHit)> {
    // An alias site substitutes the anchor's (value, tree). Resolve against
    // the anchor, but say how the alias was met. The addressed node itself
    // being the alias is a different case from the path passing *through*
    // one: the former has a token of its own a write may replace, the
    // latter resolves to bytes inside the anchor's value, which belong to
    // a different key at every depth, so `ref.nested` and `[*a][0]` stay
    // refused by the write paths.
    if let SpanTree::Alias { at, target } = span_tree {
        if segments.is_empty() {
            return resolve_span(value, target, segments)
                .map(|(span, _)| (span, AliasHit::Target { at: *at }));
        }
        return resolve_span(value, target, segments).map(|(span, _)| (span, AliasHit::Through));
    }
    if segments.is_empty() {
        return match span_tree {
            // A zero-width leaf marks an implicit null (an absent
            // block-mapping value or empty sequence item): the node has no
            // source bytes of its own. Its *position* is still the `:` / `-`
            // indicator it followed, which is where a value would be written,
            // so the resolver reports it and each caller decides. `span_at`
            // discards it (#165: an implicit null has no span to read);
            // `write_span` turns it into an insertion point.
            SpanTree::Leaf(s, e) => Some(((*s, *e), AliasHit::No)),
            SpanTree::Sequence { start, end, .. } | SpanTree::Mapping { start, end, .. } => {
                Some(((*start, *end), AliasHit::No))
            }
            SpanTree::Alias { .. } => None, // unwrapped above
        };
    }
    let (head, tail) = segments.split_first()?;
    match (head, value, span_tree) {
        (QuerySegment::Key(k), Value::Mapping(m), SpanTree::Mapping { entries, .. }) => {
            // `m` (an IndexMap) preserves insertion order, matching
            // the parallel order in `entries` (see `span_context::walk`).
            for ((mk, mv), (_, child_tree)) in m.iter().zip(entries.iter()) {
                if mk == k {
                    return resolve_span(mv, child_tree, tail);
                }
            }
            None
        }
        (QuerySegment::Index(i), Value::Sequence(seq), SpanTree::Sequence { items, .. }) => {
            let v = seq.get(*i)?;
            let t = items.get(*i)?;
            resolve_span(v, t, tail)
        }
        // Wildcard / recursive descent are unsupported because they
        // do not resolve to a *single* span; the caller would need a
        // multi-span API.
        _ => None,
    }
}

// ── Entry-line resolution (used by `remove`) ────────────────────────

/// Find the byte range of the *entire* mapping entry or sequence entry
/// addressed by `segments` — including its key / `-` indicator,
/// leading indentation, and trailing line break — so a caller can
/// splice the empty string in to delete it.
/// How `remove` should splice a given entry out of the source.
///
/// Three shapes, because "delete the entry" means three different byte
/// edits depending on what the entry shares its line with:
///
/// - [`Removal::Line`] — the entry owns whole lines; delete them.
/// - [`Removal::FlowMember`] — the entry lives inside `{…}` / `[…]`
///   alongside its siblings, so only its own span plus one separator
///   may go.
/// - [`Removal::SoleEntry`] — the entry is the last one in its
///   collection. Deleting its bytes would leave `a:` behind, which
///   re-parses as *null*, not as an empty collection — a type change,
///   not a removal. The collection is replaced with an explicit `{}`
///   or `[]` instead.
#[derive(Debug, Clone, Copy)]
pub(super) enum Removal {
    Line {
        start: usize,
        end: usize,
        multiline: bool,
    },
    FlowMember {
        start: usize,
        end: usize,
    },
    /// The entry's first line is shared with a sequence `-` indicator
    /// (`- name: x`, `- - a`): only the entry's own bytes go, through
    /// its owned range plus the following sibling's indentation, so
    /// the sibling moves up onto the indicator's line. Always guarded
    /// by the typed oracle.
    SpanWithinLine {
        start: usize,
        end: usize,
    },
    SoleEntry {
        start: usize,
        end: usize,
        empty: &'static str,
        /// Columns of indentation to re-emit before `empty`.
        ///
        /// The splice can now start *above* the entry, at the head of its
        /// comment run, so the entry's own leading whitespace is inside
        /// the replaced range and has to be written back — otherwise
        /// `a:\n  # doc\n  x: 1` collapses to `a:\n{}`, which is not
        /// `a`'s value at all.
        indent: usize,
    },
}

impl Removal {
    /// The first byte the removal splices.
    pub(super) fn start(&self) -> usize {
        match self {
            Self::Line { start, .. }
            | Self::FlowMember { start, .. }
            | Self::SpanWithinLine { start, .. }
            | Self::SoleEntry { start, .. } => *start,
        }
    }

    /// What to splice, and what to put back:
    /// `(start, end, multiline, replacement)`. Only `Line` can take the
    /// unguarded fast path in [`Document::remove`]; the others always
    /// face the oracle, because they edit *inside* a line shared with
    /// other data.
    pub(super) fn splice(self) -> (usize, usize, bool, String) {
        match self {
            Self::Line {
                start,
                end,
                multiline,
            } => (start, end, multiline, String::new()),
            Self::FlowMember { start, end } | Self::SpanWithinLine { start, end } => {
                (start, end, true, String::new())
            }
            Self::SoleEntry {
                start,
                end,
                empty,
                indent,
            } => (start, end, true, format!("{}{empty}", " ".repeat(indent))),
        }
    }
}

/// Widen a flow member's span to take exactly one separator with it,
/// and its whole line when the splice would leave that line blank.
///
/// `{x: 1, y: 2}` minus `x` must become `{y: 2}`, not `{, y: 2}`. The
/// comma *after* the member is preferred; the last member takes the one
/// *before* it instead. A lone member has no separator to take — that is
/// [`Removal::SoleEntry`]'s job, not this one.
///
/// Only spaces and tabs are crossed while looking. A separator parked on
/// another line (a multi-line flow collection) is deliberately not
/// matched: the resulting splice would still be guarded by the typed
/// oracle, so the outcome is a refusal rather than a mangled document.
///
/// The separator walk alone is not the whole answer for a **wrapped**
/// collection, where a member can be the only thing on its line — see
/// [`absorb_emptied_line`].
pub(super) fn flow_member_range(source: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = source.as_bytes();

    // Forward: `x: 1, y: 2` → take `, ` after the member.
    let mut i = end;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b',' {
        i += 1;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        return absorb_emptied_line(source, start, i);
    }

    // Backward: the member is last, so take the `, ` before it.
    let mut j = start;
    while j > 0 && matches!(bytes[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    if j > 0 && bytes[j - 1] == b',' {
        return absorb_emptied_line(source, j - 1, end);
    }

    absorb_emptied_line(source, start, end)
}

/// Give a flow member its whole line when removing it would leave that
/// line holding nothing but indentation.
///
/// A flow collection wrapped over several lines puts one member per
/// line, so splicing out just the member's bytes leaves the line's
/// indentation behind as a whitespace-only line:
///
/// ```text
/// ports: [        remove("ports[0]")     ports: [
///   80,                   ->              ␣␣
///   443,                                  443,
/// ]                                     ]
/// ```
///
/// The result still loads — this is not corruption — but it writes
/// trailing whitespace onto a line that had none, which is what
/// `git diff --check`, `yamllint` and most pre-commit hooks exist to
/// catch. A lossless CST that edits one member should not hand its
/// caller a diff their own lint rejects.
///
/// The condition is deliberately "the member is alone on its line",
/// not "the collection is wrapped". Anything else surviving on the line
/// keeps the line:
///
/// - `ports: [80,` — the opening indicator is on it, so it stays.
/// - `  443]` — the closing indicator is on it, so it stays.
/// - `  80, # http` — the comment is on it, so it stays, and what a
///   comment left behind by a removal *means* stays the caller's
///   question rather than being decided here by a whitespace rule.
///
/// The line terminator goes with the line, `\r\n` included; taking the
/// `\n` and leaving the `\r` would plant a lone CR in a CRLF document.
pub(super) fn absorb_emptied_line(source: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = source.as_bytes();

    // Everything before the member on its line must be indentation.
    let line_start = source[..start].rfind('\n').map_or(0, |nl| nl + 1);
    if !source[line_start..start]
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t'))
    {
        return (start, end);
    }

    // And everything after it must be indentation up to the terminator.
    // A `]`, a `#`, or a sibling member here means the line still has
    // content, and the member does not own it.
    let mut i = end;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    match bytes.get(i) {
        Some(b'\n') => (line_start, i + 1),
        Some(b'\r') if bytes.get(i + 1) == Some(&b'\n') => (line_start, i + 2),
        // No terminator to take (end of source): leave the range alone
        // rather than swallow an indent with nothing to fold it into.
        _ => (start, end),
    }
}

/// Is the collection at `start` written in flow style (`{…}` / `[…]`)?
pub(super) fn is_flow_collection(source: &str, start: usize) -> bool {
    source
        .as_bytes()
        .get(start)
        .is_some_and(|b| matches!(b, b'{' | b'['))
}

/// The collection's span with any trailing whitespace given back.
///
/// A collection's span can run to the end of the line holding its last
/// value, newline included. Overwriting that range with `{}` would take
/// the document's final newline with it — `only: 1\n` becoming `{}`
/// rather than `{}\n`. Harmless to a parser, but this is a lossless CST:
/// a vanished trailing newline is a whole-file diff and trips
/// `.gitattributes` and CI end-of-file checks.
pub(super) fn collection_span_trimmed(source: &str, start: usize, end: usize) -> (usize, usize) {
    let trimmed = source[..end].trim_end_matches(YAML_BLANK).len();
    (start, trimmed.max(start))
}
