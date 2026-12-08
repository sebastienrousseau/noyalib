// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! The scalar style an edit site calls for.

use super::{
    Error, GreenChild, GreenNode, Number, Result, String, SyntaxKind, ToString as _, Value,
    can_use_block_literal, format_block_literal, format_double_quoted, format_single_quoted,
    is_plain_safe, is_plain_safe_in_flow, is_yaml_blank,
};

/// Advances past blank lines that a keep-chomped block scalar owns.
///
/// A blank line is normally trivia, and a new sibling key may be spliced
/// in above it. Under `|+` or `>+` it is not trivia — chomping is what
/// decides, and "keep" means the trailing line breaks are part of the
/// value. Splicing above them moves them out of the scalar and into the
/// document, so the key that was asked for is added correctly and a
/// *different* key's value silently loses a newline (#429).
///
/// Nothing fails when that happens: the document still parses, every
/// byte is still present, and a diff of the raw text looks like an
/// ordinary insertion. Only the value changed.
///
/// The scan is bounded to the anchor entry's own span and only looks for
/// a header, so it errs toward treating blanks as content. That
/// direction is the safe one: a false positive puts a new key one line
/// lower than a reader might expect, which is cosmetic; a false negative
/// corrupts a value.
pub(super) fn extend_past_kept_blank_lines(source: &str, start: usize, line_end: usize) -> usize {
    if !span_holds_keep_chomped_header(source, start, line_end) {
        return line_end;
    }
    let bytes = source.as_bytes();
    let mut i = line_end;
    while i < bytes.len() {
        let stop = end_of_line(source, i);
        if !is_yaml_blank(&source[i..stop]) {
            break;
        }
        i = stop;
        if stop == line_end {
            break;
        }
    }
    i
}

/// Whether `start..end` contains a `|+` or `>+` block-scalar header.
///
/// Deliberately crude: a `|+` inside a quoted string counts. Getting
/// this wrong in the permissive direction costs a blank line's placement;
/// getting it wrong the other way costs a value.
pub(super) fn span_holds_keep_chomped_header(source: &str, start: usize, end: usize) -> bool {
    let end = end.min(source.len());
    if start >= end {
        return false;
    }
    let region = &source[start..end];
    region.contains("|+") || region.contains(">+")
}

pub(super) fn end_of_line(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = pos.min(bytes.len());
    while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
        i += 1;
    }
    if bytes.get(i) == Some(&b'\r') && bytes.get(i + 1) == Some(&b'\n') {
        i + 2
    } else if i < bytes.len() {
        i + 1
    } else {
        i
    }
}

/// [`locate_preceding_dash`] for an implicit-null item, which owns no
/// bytes: its empty value span sits *at* the `-` indicator itself (the
/// scanner marks the missing value there), or -- when trailing blanks
/// intervene -- past the line break. Both shapes resolve to the dash
/// (#336).
pub(super) fn locate_dash_at_or_across_break(source: &str, value_start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(value_start) == Some(&b'-') {
        return Some(value_start);
    }
    let mut i = value_start;
    if i > 0 && bytes[i - 1] == b'\n' {
        i -= 1;
        if i > 0 && bytes[i - 1] == b'\r' {
            i -= 1;
        }
    } else if i > 0 && bytes[i - 1] == b'\r' {
        i -= 1;
    }
    locate_preceding_dash(source, i)
}

/// The position just past the indentation of the line starting at
/// `line_start`: spaces and tabs skipped, stopping at content or the
/// line break.
pub(super) fn skip_line_indent(source: &str, line_start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = line_start;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

pub(super) fn locate_preceding_dash(source: &str, value_start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = value_start;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b' ' | b'\t' => {}
            b'-' => return Some(i),
            b'\n' | b'\r' => return None,
            _ => return None,
        }
    }
    None
}

// ── Green-tree leaf lookup ──────────────────────────────────────────

/// Return the [`SyntaxKind`] of the leaf containing byte position
/// `target` in `node`. Walks the green tree recursively with a
/// running offset.
pub(super) fn leaf_kind_at(node: &GreenNode, target: usize) -> Option<SyntaxKind> {
    let mut pos = 0;
    for child in node.children() {
        let len = child.text_len();
        match child {
            GreenChild::Token { kind, .. } => {
                if pos <= target && target < pos + len {
                    return Some(*kind);
                }
            }
            GreenChild::Node(inner) => {
                if pos <= target && target < pos + len {
                    return leaf_kind_at(inner, target - pos);
                }
            }
        }
        pos += len;
    }
    None
}

/// If the leaf at byte `target` lives inside a `BlockMapping`'s
/// `MappingEntry`, scan the *other* entries' value scalars and
/// return their dominant scalar style — but only when that style is
/// `SingleQuotedScalar` or `DoubleQuotedScalar`. A plain-dominant
/// neighbourhood returns `None` (plain is the default fallback for
/// a plain site, so the caller does not need a hint).
pub(super) fn sibling_dominant_scalar_kind(node: &GreenNode, target: usize) -> Option<SyntaxKind> {
    let (mapping, entry) = enclosing_mapping_and_entry(node, target, 0)?;
    dominant_sibling_value_kind(mapping, entry)
}

/// Walk the tree and return `(BlockMapping, MappingEntry)` ancestors
/// of the leaf at byte `target`, when both exist. Recursion is
/// linear in the tree height plus the children scanned per level.
pub(super) fn enclosing_mapping_and_entry(
    node: &GreenNode,
    target: usize,
    base: usize,
) -> Option<(&GreenNode, &GreenNode)> {
    fn walk<'a>(
        node: &'a GreenNode,
        target: usize,
        base: usize,
        cur_mapping: Option<&'a GreenNode>,
        cur_entry: Option<&'a GreenNode>,
    ) -> Option<(&'a GreenNode, &'a GreenNode)> {
        let mut pos = base;
        for child in node.children() {
            let len = child.text_len();
            if pos <= target && target < pos + len {
                match child {
                    GreenChild::Token { .. } => {
                        if let (Some(m), Some(e)) = (cur_mapping, cur_entry) {
                            return Some((m, e));
                        }
                        return None;
                    }
                    GreenChild::Node(inner) => {
                        let new_mapping = if inner.kind() == SyntaxKind::BlockMapping {
                            Some(inner)
                        } else {
                            cur_mapping
                        };
                        let new_entry = if inner.kind() == SyntaxKind::MappingEntry {
                            Some(inner)
                        } else {
                            cur_entry
                        };
                        if let Some(found) = walk(inner, target, pos, new_mapping, new_entry) {
                            return Some(found);
                        }
                    }
                }
            }
            pos += len;
        }
        None
    }
    walk(node, target, base, None, None)
}

/// Tally value-scalar kinds of every `MappingEntry` child of
/// `mapping` *except* the entry being modified. Return the
/// dominant quoted style if and only if it is uniquely the most
/// frequent and there are at least two siblings vouching for it.
pub(super) fn dominant_sibling_value_kind(
    mapping: &GreenNode,
    exclude: &GreenNode,
) -> Option<SyntaxKind> {
    let exclude_ptr: *const GreenNode = exclude;
    let mut plain = 0usize;
    let mut single = 0usize;
    let mut double = 0usize;
    for child in mapping.children() {
        if let GreenChild::Node(entry) = child {
            if entry.kind() != SyntaxKind::MappingEntry {
                continue;
            }
            // Cheap pointer-equality check — both come from the same
            // `Arc<[GreenChild]>` storage in this tree, so identity
            // comparison is reliable.
            let entry_ptr: *const GreenNode = entry;
            if core::ptr::eq(entry_ptr, exclude_ptr) {
                continue;
            }
            match entry_value_scalar_kind(entry) {
                Some(SyntaxKind::PlainScalar) => plain += 1,
                Some(SyntaxKind::SingleQuotedScalar) => single += 1,
                Some(SyntaxKind::DoubleQuotedScalar) => double += 1,
                _ => {}
            }
        }
    }
    // Need at least two siblings agreeing on a quoted style and a
    // strict plurality over the other quoted style and over plain.
    if single >= 2 && single > double && single > plain {
        return Some(SyntaxKind::SingleQuotedScalar);
    }
    if double >= 2 && double > single && double > plain {
        return Some(SyntaxKind::DoubleQuotedScalar);
    }
    None
}

/// Within a `MappingEntry`, return the syntax kind of the value
/// scalar (the leaf that follows `:`). `None` if the value is a
/// nested collection or otherwise not a single scalar leaf.
pub(super) fn entry_value_scalar_kind(entry: &GreenNode) -> Option<SyntaxKind> {
    let mut after_colon = false;
    for child in entry.children() {
        match child {
            GreenChild::Token { kind, .. } => {
                if *kind == SyntaxKind::ColonIndicator {
                    after_colon = true;
                    continue;
                }
                if after_colon
                    && matches!(
                        kind,
                        SyntaxKind::PlainScalar
                            | SyntaxKind::SingleQuotedScalar
                            | SyntaxKind::DoubleQuotedScalar
                            | SyntaxKind::LiteralScalar
                            | SyntaxKind::FoldedScalar
                    )
                {
                    return Some(*kind);
                }
                // Whitespace / newline / comment leaves are skipped.
            }
            GreenChild::Node(_) => {
                if after_colon {
                    // Nested collection — value is not a single scalar.
                    return None;
                }
            }
        }
    }
    None
}

// ── Value → YAML scalar fragment ────────────────────────────────────

/// Context the formatter consults when picking a YAML representation
/// for a replacement value at a particular site.
pub(super) struct SiteContext {
    /// The existing leaf's syntax kind at the splice site.
    pub(super) kind: SyntaxKind,
    /// A dominant sibling scalar style, when one is unambiguous.
    /// Only consulted when [`Self::kind`] is `PlainScalar`.
    pub(super) neighbour: Option<SyntaxKind>,
    /// Column of the first non-whitespace byte on the line that
    /// owns the splice site. Used to decide block-scalar
    /// continuation indent.
    pub(super) entry_col: usize,
    /// Whether the leaf sits inside a `[…]` / `{…}` flow collection.
    /// Flow context forbids block scalars and gives `,` `[` `]` `{`
    /// `}` structural meaning anywhere in a plain scalar, so the
    /// spelling rules differ from block context (#332).
    pub(super) in_flow: bool,
}

pub(super) fn format_value_for_site(value: &Value, ctx: &SiteContext) -> Result<String> {
    match value {
        Value::Null => Ok("null".to_string()),
        Value::Bool(true) => Ok("true".to_string()),
        Value::Bool(false) => Ok("false".to_string()),
        Value::Number(n) => Ok(format_number(n)),
        Value::String(s) => format_string_for_site(s, ctx),
        Value::Sequence(_) | Value::Mapping(_) => Err(Error::Parse(
            "set_value cannot replace a scalar with a collection (use `set` with a fragment)"
                .into(),
        )),
        Value::Tagged(t) => format_value_for_site(t.value(), ctx),
    }
}

pub(in crate::cst) fn format_number(n: &Number) -> String {
    // `Number`'s `Display` matches the YAML 1.2 plain representation
    // for the integer/float variants we emit here.
    n.to_string()
}

pub(super) fn format_string_for_site(s: &str, ctx: &SiteContext) -> Result<String> {
    // CR and the Unicode line separators survive only double-quoted,
    // escaped: a literal block normalises `\r` into its own line
    // breaks, and NEL/LS/PS pass through plain or single-quoted styles
    // as raw bytes that read back as line breaks (#335). The C1 block
    // and the non-characters U+FFFE/U+FFFF are outside `c-printable`
    // (§5.1), so they take the same route with a hex escape (#379).
    if s.chars().any(|c| {
        matches!(
            c,
            '\r' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
        ) || ('\u{7f}'..='\u{9f}').contains(&c)
            || (c < '\u{20}' && c != '\t' && c != '\n')
    }) {
        return Ok(format_double_quoted(s));
    }

    if ctx.in_flow {
        return Ok(format_string_in_flow(s, ctx.kind));
    }
    // Multi-line string in a block context: prefer a literal block
    // scalar (`|` / `|-`) over `\n`-escaped double quotes — a
    // Renovate-style edit that lifts a one-line value into many
    // lines should look like the rest of the file would have, not
    // an escaped one-liner.
    if s.contains('\n') && can_use_block_literal(s) && is_block_site(ctx.kind) {
        return Ok(format_block_literal(s, ctx.entry_col));
    }

    match ctx.kind {
        SyntaxKind::PlainScalar => {
            // Neighbour preference only kicks in when the current
            // site is plain — i.e. there is no existing quoting
            // intent to preserve. A surrounding mapping that
            // unambiguously prefers one quoted style nudges the new
            // value into the same style.
            match ctx.neighbour {
                Some(SyntaxKind::SingleQuotedScalar) if !s.contains('\n') => {
                    Ok(format_single_quoted(s))
                }
                Some(SyntaxKind::DoubleQuotedScalar) => Ok(format_double_quoted(s)),
                _ => {
                    if is_plain_safe(s) {
                        Ok(s.to_string())
                    } else {
                        Ok(format_double_quoted(s))
                    }
                }
            }
        }
        SyntaxKind::SingleQuotedScalar => Ok(format_single_quoted(s)),
        SyntaxKind::DoubleQuotedScalar => Ok(format_double_quoted(s)),
        SyntaxKind::LiteralScalar | SyntaxKind::FoldedScalar => {
            // Replacing a block scalar with a *single-line* string
            // is a legitimate edit (e.g. truncating a longer note
            // back to one line). Emit the natural plain/quoted
            // shape rather than a one-line block literal.
            if !s.contains('\n') {
                if is_plain_safe(s) {
                    Ok(s.to_string())
                } else {
                    Ok(format_double_quoted(s))
                }
            } else if can_use_block_literal(s) {
                Ok(format_block_literal(s, ctx.entry_col))
            } else {
                Err(Error::Parse(
                    "set_value: existing block scalar can only be replaced with a string \
                     whose content lines do not begin with whitespace or control characters yet"
                        .into(),
                ))
            }
        }
        _ => Err(Error::Parse(
            "set_value: target site is not a scalar leaf".into(),
        )),
    }
}

/// Spell `s` for a leaf inside a flow collection. Block scalars do
/// not exist in flow context, so a multi-line value is double-quoted
/// with `\n` escapes; a one-line value keeps the leaf's quoting style,
/// and a plain leaf stays plain only when [`is_plain_safe_in_flow`]
/// says the flow indicators cannot misread it (#332).
pub(super) fn format_string_in_flow(s: &str, kind: SyntaxKind) -> String {
    if s.contains('\n') {
        return format_double_quoted(s);
    }
    match kind {
        SyntaxKind::SingleQuotedScalar => format_single_quoted(s),
        SyntaxKind::DoubleQuotedScalar => format_double_quoted(s),
        _ => {
            if is_plain_safe_in_flow(s) {
                s.to_string()
            } else {
                format_double_quoted(s)
            }
        }
    }
}

/// Whether the leaf at byte `target` has a `FlowMapping` or
/// `FlowSequence` ancestor. Block collections cannot nest inside flow
/// ones, so any flow ancestor means the leaf is in flow context.
pub(super) fn in_flow_collection(node: &GreenNode, target: usize) -> bool {
    let mut pos = 0;
    for child in node.children() {
        let len = child.text_len();
        if pos <= target && target < pos + len {
            return match child {
                GreenChild::Token { .. } => false,
                GreenChild::Node(inner) => {
                    matches!(
                        inner.kind(),
                        SyntaxKind::FlowMapping | SyntaxKind::FlowSequence
                    ) || in_flow_collection(inner, target - pos)
                }
            };
        }
        pos += len;
    }
    false
}

/// `true` when the existing leaf's syntax kind belongs to a
/// block-context scalar — block mappings/sequences are the only
/// place a literal `|` block scalar makes sense.
pub(super) fn is_block_site(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::PlainScalar
            | SyntaxKind::SingleQuotedScalar
            | SyntaxKind::DoubleQuotedScalar
            | SyntaxKind::LiteralScalar
            | SyntaxKind::FoldedScalar
    )
}
