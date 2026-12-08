// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Indentation, line breaks and the document's dominant styles.

use super::{
    GreenChild, GreenNode, QuerySegment, String, SyntaxKind, ToOwned as _, Value, YAML_BLANK,
    end_of_line, is_keep_chomped_block_scalar, locate_preceding_dash, parse_query_path,
    skip_line_indent, walk_tokens,
};

/// Walk backward from `value_start` past inline whitespace and find
/// the `-` indicator that opened this sequence entry. Returns its
/// byte offset, or `None` if no dash is found on the same line.
/// Resolve `path` against `value` and return the addressed value.
/// Mirrors the resolution logic of `span_at` but works directly on
/// the typed [`Value`] tree.
pub(super) fn path_value<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let segments = parse_query_path(path);
    let mut cur = value;
    for seg in &segments {
        match (seg, cur) {
            (QuerySegment::Key(k), Value::Mapping(m)) => {
                let (_k, v) = m.iter().find(|(mk, _)| *mk == k)?;
                cur = v;
            }
            (QuerySegment::Index(i), Value::Sequence(seq)) => {
                cur = seq.get(*i)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

/// Column of the `-` indicator on the same line as `value_start`,
/// found by walking backward over inline whitespace. `None` if no
/// dash precedes the value on its line.
pub(super) fn column_of_preceding_dash(source: &str, value_start: usize) -> Option<usize> {
    let dash_pos = locate_preceding_dash(source, value_start)?;
    let bytes = source.as_bytes();
    let mut line_start = dash_pos;
    while line_start > 0 && bytes[line_start - 1] != b'\n' {
        line_start -= 1;
    }
    Some(dash_pos - line_start)
}

/// Walk every line in `source`, find pairs of consecutive
/// non-empty/non-comment lines where the second is more deeply
/// indented than the first, and return the smallest such delta —
/// the file's indent step. Defaults to `2` when nothing is detected
/// (single-level documents, all-top-level mappings).
///
/// Tab-indented lines are skipped: tabs cannot serve as YAML
/// indentation per spec §6.1, and trying to mix them into the
/// detection produces nonsense for the typical-case mixed-edit
/// scenario.
pub(super) fn detect_indent_unit(source: &str) -> usize {
    let mut prev_indent: Option<usize> = None;
    let mut min_step: Option<usize> = None;
    for line in source.lines() {
        // Count leading spaces; bail on tab-indented lines.
        let mut spaces = 0;
        let bytes = line.as_bytes();
        let mut tab_seen = false;
        for &b in bytes {
            if b == b' ' {
                spaces += 1;
            } else if b == b'\t' {
                tab_seen = true;
                break;
            } else {
                break;
            }
        }
        if tab_seen {
            // Tab line — leaves prev_indent unchanged so the next
            // pair compares across the tab line.
            continue;
        }
        // Skip blank and comment-only lines.
        let trimmed = &line[spaces..];
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(prev) = prev_indent
            && spaces > prev
        {
            let step = spaces - prev;
            min_step = Some(min_step.map_or(step, |m| m.min(step)));
        }
        prev_indent = Some(spaces);
    }
    min_step.unwrap_or(2)
}

/// Column of the *key* that owns the value at `value_start`.
///
/// Two layouts to handle:
///
/// - **Inline:** `key: value` — key and value share a line. The key's
///   column is where the key token starts on that line: past the
///   leading spaces **and past any `- ` sequence indicators**, which
///   own the columns before a key on a `- key: value` item line (#499).
///   On `  - name: web` the key's column is 4, not the dash's 2 — a
///   sibling entry spliced at 2 lands where the parser expects another
///   `- ` item.
/// - **Nested block:** `key:\n  child: …` — the value's first byte
///   sits on a child line, indented past the key. The key's column is
///   found on an *earlier* non-blank/non-comment line whose indent is
///   *smaller* than the value-line's indent, counting `- ` indicators
///   on that line the same way.
///
/// Walks backwards from `value_start`, skipping blank and comment
/// lines. Falls back to the value line's own column for the inline
/// case.
///
/// Returns `None` if `value_start` is out of range.
pub(super) fn column_of_key_at(source: &str, value_start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if value_start > bytes.len() {
        return None;
    }

    let leading_spaces = |start: usize| -> usize {
        let mut c = 0;
        while start + c < bytes.len() && bytes[start + c] == b' ' {
            c += 1;
        }
        c
    };

    let value_line_start = start_of_line(source, value_start);
    let value_col = leading_spaces(value_line_start);

    // Where a key token can start on the line beginning at `start` with
    // `col` leading spaces: past any `- ` sequence indicators (nested
    // `- - ` included). Each indicator owns its column — an entry
    // spliced there reads as another sequence item, not as the key's
    // sibling (#499).
    let past_dash_indicators = |start: usize, col: usize| -> usize {
        let mut i = start + col;
        while i + 1 < bytes.len() && bytes[i] == b'-' && matches!(bytes[i + 1], b' ' | b'\t') {
            i += 1;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
        }
        i - start
    };

    // If there is real content (not just whitespace) on the value line
    // at or before `value_start`, the key is inline on this same line.
    let mut probe = value_line_start + value_col;
    let mut inline_content = false;
    while probe < value_start {
        let b = bytes[probe];
        if b != b' ' && b != b'\t' {
            inline_content = true;
            break;
        }
        probe += 1;
    }
    if inline_content {
        return Some(past_dash_indicators(value_line_start, value_col));
    }

    // Nested case: walk backward by line, skipping blanks and
    // comment-only lines, until we find content at a *smaller* column.
    if value_line_start == 0 {
        return Some(value_col);
    }
    let mut cursor = value_line_start - 1; // past the trailing '\n'
    loop {
        // Find the start of the line ending at `cursor`.
        let mut prev_start = cursor;
        while prev_start > 0 && bytes[prev_start - 1] != b'\n' {
            prev_start -= 1;
        }
        let prev_col = leading_spaces(prev_start);
        let first_content = prev_start + prev_col;
        let after_content = cursor; // cursor still points at the '\n' index
        let is_blank = first_content >= after_content;
        let is_comment = !is_blank && bytes[first_content] == b'#';
        if !is_blank && !is_comment && prev_col < value_col {
            return Some(past_dash_indicators(prev_start, prev_col));
        }
        if prev_start == 0 {
            return Some(value_col);
        }
        cursor = prev_start - 1;
    }
}

/// The column a replacement must sit at when the value it replaces
/// occupies its own lines.
///
/// Normally that is the old value's own indent. A block *sequence* is
/// allowed to sit at its key's own column — `on:` / `- push`, the
/// GitHub Actions and Ansible idiom — and a value written there does
/// not re-parse as that key's value, so the answer is one indent step
/// past the key instead. [`sole_entry_range`](super::entry_spans::sole_entry_range) makes the same call when
/// `remove` empties a sole entry, which is why `on:` / `- push` becomes
/// `on:` / `  []` rather than `on:` / `[]`.
///
/// `line_start` is the first byte of the line the old value begins.
pub(super) fn own_line_replacement_column(source: &str, line_start: usize, unit: usize) -> usize {
    let own = skip_line_indent(source, line_start) - line_start;
    let key = column_of_key_at(source, line_start).unwrap_or(own);
    if own <= key { key + unit } else { own }
}

/// Walk every scalar leaf in the green tree and pick the
/// dominant *quoted* style. Plain mapping keys overwhelm any
/// real signal from the values so we deliberately ignore them —
/// the question we want to answer is "when the user *did* quote
/// a value, did they reach for `'…'` or `\"…\"`?". Documents
/// with no quoted scalars at all default to `Plain` (the
/// simplest form, matching what most YAML files do for short
/// values).
pub(super) fn detect_dominant_quote_style(root: &GreenNode) -> crate::ScalarStyle {
    let mut single = 0_usize;
    let mut double = 0_usize;
    walk_tokens(root, 0, &mut |kind, _| match kind {
        SyntaxKind::SingleQuotedScalar => single += 1,
        SyntaxKind::DoubleQuotedScalar => double += 1,
        _ => {}
    });
    if single == 0 && double == 0 {
        return crate::ScalarStyle::Plain;
    }
    if single >= double {
        crate::ScalarStyle::SingleQuoted
    } else {
        crate::ScalarStyle::DoubleQuoted
    }
}

/// Walk every collection leaf and pick the majority shape —
/// block (`BlockMapping` / `BlockSequence`) vs flow
/// (`FlowMapping` / `FlowSequence`). The result drives the
/// "block vs flow" decision in [`crate::cst::Entry::insert_value`]
/// when emitting a typed collection.
pub(super) fn detect_dominant_flow_style(root: &GreenNode) -> crate::FlowStyle {
    let mut block = 0_usize;
    let mut flow = 0_usize;
    walk_collections(root, &mut |kind| match kind {
        SyntaxKind::BlockMapping | SyntaxKind::BlockSequence => block += 1,
        SyntaxKind::FlowMapping | SyntaxKind::FlowSequence => flow += 1,
        _ => {}
    });
    if flow > block {
        crate::FlowStyle::Auto
    } else {
        crate::FlowStyle::Block
    }
}

/// Walk every node (not token) in the green tree, calling
/// `visit` with each composite node's `SyntaxKind`.
pub(super) fn walk_collections(node: &GreenNode, visit: &mut dyn FnMut(SyntaxKind)) {
    visit(node.kind());
    for child in node.children() {
        if let GreenChild::Node(inner) = child {
            walk_collections(inner, visit);
        }
    }
}

/// The end of the anchor entry's own last line: the line a new sibling is
/// spliced after.
///
/// Not simply `end_of_line(end)`. The two span sources disagree about
/// where a nested block collection stops. `resolve_path_in_green` trims it
/// to its content, but the loader's span tree runs on to the next token,
/// sweeping up the blank and comment lines that follow. That difference is
/// invisible for a scalar entry, where there is nothing to sweep, and for
/// an entry with nothing after it. It shows when the mapping's last entry
/// is a *nested block collection* with a comment beneath it: the anchor
/// landed past the comment, so the new key was written after it and the
/// comment became that key's head comment instead of the document's
/// (#418).
///
/// The last line the entry owns is therefore the last one in `start..end`
/// that is not blank and not a comment sitting *outside* the entry.
/// Indentation is what tells those apart, and `column` is the entry's own:
///
/// - a comment indented *strictly deeper* than the entry sits inside its
///   block, so a new sibling goes after it;
/// - a comment at the entry's own column or shallower is not inside it,
///   and a sibling goes before it. At the entry's own column it could be
///   read either way, and going before is what the anchor did until #288.
///
/// The line holding `start` always counts, because the entry begins there,
/// and a blank line is trivia — except inside a keep-chomped block scalar,
/// which is handled before the walk begins.
///
/// Indentation here counts a tab as one column, where `column_of_key_at`
/// counts leading spaces only. The two can therefore disagree about a
/// tab-indented comment. That is deliberate: a tab is not valid YAML
/// indentation (#428), so there is no right column to give it, and this
/// keeps the measure total rather than guessing.
///
/// Only comments outside the entry move, which is the reported class: a
/// document-final comment after a nested block, at the mapping's own
/// column or at the document's. A comment indented inside the block keeps
/// the behaviour it has had since #288, which is the better answer there
/// and not what the report is about.
// Issue #418, a regression from #288.
pub(super) fn anchor_line_end(source: &str, start: usize, end: usize, column: usize) -> usize {
    // A blank line is trivia only when it cannot be content. Inside a
    // keep-chomped block scalar (`|+`, `>+`) the trailing blanks *are*
    // the value — which is why `trim_value_span` hands such a span back
    // untrimmed — and dropping them here would splice into the middle of
    // the scalar and silently shorten a value the caller never named.
    // The scalar can sit anywhere under the anchor, not only at its top,
    // so the question is asked of the whole span.
    let blank_may_be_content = span_holds_keep_chomped_scalar(source, start, end);
    let mut best = end_of_line(source, start);
    let mut i = best;
    while i < end {
        let line_end = end_of_line(source, i);
        let line = &source[i..line_end];
        let text = line.trim_matches(YAML_BLANK);
        let owned = if text.is_empty() {
            blank_may_be_content
        } else if text.starts_with('#') {
            line.len() - line.trim_start_matches([' ', '\t']).len() > column
        } else {
            true
        };
        if owned {
            best = line_end;
        }
        if line_end == i {
            break;
        }
        i = line_end;
    }
    best
}

/// Whether `start..end` holds the header of a keep-chomped block scalar,
/// which makes a blank line inside that span possibly the scalar's own
/// content rather than trivia.
///
/// Deliberately errs toward `true`: a `|+` inside a quoted string counts,
/// and so does one under an entry whose blanks are not in fact its own.
/// The asymmetry decides the direction. A false `true` places a new key
/// below a blank line, which is a matter of taste; a false `false`
/// truncates a value, which is data loss.
pub(super) fn span_holds_keep_chomped_scalar(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        let line_end = end_of_line(source, i).min(end);
        // `is_keep_chomped_block_scalar` expects the value's first byte,
        // so offer it each indicator on the line in turn; it rejects
        // anything that is not a header.
        //
        // Each offer gets a three-byte window rather than the rest of the
        // line. A header is the indicator plus, in either order, one
        // indentation digit and one chomping character, so a `+` that
        // belongs to it is always within two bytes. Handing over the
        // whole line instead would make a line of `|||...|` cost a scan
        // per pipe, and this runs on every insert.
        for (offset, _) in bytes[i..line_end]
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(**b, b'|' | b'>'))
        {
            let at = i + offset;
            if is_keep_chomped_block_scalar(source, at, (at + 3).min(line_end)) {
                return true;
            }
        }
        if line_end == i {
            break;
        }
        i = line_end;
    }
    false
}

/// Position of the byte immediately past the next `\n` at or after
/// `pos`. If `pos` already points past a newline, returns `pos`.
/// At end-of-input, returns `source.len()`.
/// The line break this document uses, for a splice that adds a line.
///
/// A splice derives its indentation from the site rather than assuming
/// two spaces; the terminator deserves the same treatment. Returns
/// `"\r\n"` for wholly CRLF source and `"\r"` for wholly CR source.
/// An LF document, a mixed one, and a single unterminated line all yield
/// `"\n"`: mixed input has no
/// convention to honour, and picking one would rewrite bytes the caller
/// did not ask about.
pub(super) fn document_break(source: &str) -> &'static str {
    let bytes = source.as_bytes();
    let mut convention = None;
    let mut i = 0;
    while i < bytes.len() {
        let nl = match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                i += 1;
                "\r\n"
            }
            b'\r' => "\r",
            b'\n' => "\n",
            _ => {
                i += 1;
                continue;
            }
        };
        if convention.is_some_and(|previous| previous != nl) {
            return "\n";
        }
        convention = Some(nl);
        i += 1;
    }
    convention.unwrap_or("\n")
}

/// A finished fragment with its own line breaks re-spelled in the
/// document's convention ([`document_break`]).
///
/// The emitters are `\n`-separated by design (see
/// [`indent_continuation_lines`](super::shape_oracle::indent_continuation_lines)), and a splice that *adds* a line takes
/// the document's spelling instead. An insertion learned that in #261;
/// a replacement grows lines too, whenever the value written has more of
/// them than the value replaced, and did not.
///
/// Applied to the finished fragment rather than inside a formatter, so
/// that every producer on the path is covered: the block literal's body,
/// a multi-line single-quoted scalar, and the break a hoisted comment
/// sits above. [`format_block_literal`](super::scalar_style::format_block_literal) itself stays `\n`-only, because
/// the insertion path shares it and re-spells later.
///
/// A blind substitution is safe because no fragment can carry a raw
/// `\r`: every string containing one is routed to double-quoted style
/// and escaped, by `format_string_for_site` and by the serializer alike
/// (#335). So `\r\r\n` is unreachable.
pub(super) fn respell_breaks(fragment: &str, nl: &str) -> String {
    if nl == "\n" || !fragment.contains('\n') {
        return fragment.to_owned();
    }
    fragment.replace('\n', nl)
}

/// The line break a splice at `pos` must supply for itself, if any.
///
/// [`end_of_line`] returns the byte after the line's break, or the end
/// of the source when the last line has no terminator. Splicing a new
/// entry at that second position would land it on the tail of the last
/// line (`a: 1  b: 2`), so the new text has to open with a break of its
/// own — in the document's own spelling ([`document_break`]).
/// Everywhere else this is empty.
pub(super) fn leading_break_for_splice(source: &str, pos: usize) -> &'static str {
    if pos == 0 || matches!(source.as_bytes()[pos - 1], b'\r' | b'\n') {
        ""
    } else {
        document_break(source)
    }
}

/// Position of the first byte of the line containing `pos`: `0`, or the
/// byte just past the preceding YAML break. CRLF stays one break.
/// The mirror of [`end_of_line`].
pub(super) fn start_of_line(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = pos.min(bytes.len());
    if bytes.get(i) == Some(&b'\n') && i > 0 && bytes[i - 1] == b'\r' {
        i -= 1;
    }
    while i > 0 && !matches!(bytes[i - 1], b'\r' | b'\n') {
        i -= 1;
    }
    i
}
