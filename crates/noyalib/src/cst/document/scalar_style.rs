// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Formatting a scalar for an edit site: plain, quoted or block.

use super::*;

/// Conservative check: a string is safely representable as a literal
/// block scalar only when none of its lines begin with a horizontal
/// whitespace character (which would require an explicit indent
/// indicator we do not yet emit), it contains no control characters
/// other than `\n`, no character the scanner refuses in an unquoted
/// scalar, and its trailing-newline count is zero or one (matched by
/// the `|-` and `|` chomping indicators respectively).
pub(in crate::cst) fn can_use_block_literal(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    // Reject control characters except `\n` and `\t` between content.
    for &b in s.as_bytes() {
        if (b < 0x20 && b != b'\n' && b != b'\t') || b == 0x7F {
            return false;
        }
    }
    // Reject what the scanner refuses in a block scalar but accepts in
    // a double-quoted one (#533): a C1 control other than NEL, the
    // non-characters U+FFFE and U+FFFF, and a byte order mark. Only the
    // `serde_yaml` profile reads a BOM there, and the writer does not
    // know the profile, so the double-quoted escape carries it instead.
    if s.chars().any(|c| {
        matches!(
            c,
            '\u{80}'..='\u{84}' | '\u{86}'..='\u{9f}' | '\u{fffe}' | '\u{ffff}' | '\u{feff}'
        )
    }) {
        return false;
    }
    // Strip up to one trailing newline; reject more than one.
    let trimmed = s.strip_suffix('\n').unwrap_or(s);
    if trimmed.ends_with('\n') {
        return false;
    }
    // A block literal needs at least one content line. `"\n"` strips to
    // nothing, which would emit a header with an empty body —
    //
    //     a: |
    //     b: 2
    //
    // and that does not parse. Double quoting carries it instead. Found
    // by the `set_value` round-trip property test.
    if trimmed.is_empty() {
        return false;
    }
    // No line may start with a space or tab — that requires an
    // explicit indentation indicator we do not emit yet.
    for line in trimmed.split('\n') {
        if line.starts_with(' ') || line.starts_with('\t') {
            return false;
        }
    }
    true
}

/// Format `s` as a literal block scalar (`|` or `|-`) at
/// `entry_col + 2` indent.
pub(in crate::cst) fn format_block_literal(s: &str, entry_col: usize) -> String {
    let trailing_nl = s.ends_with('\n');
    let body = if trailing_nl { &s[..s.len() - 1] } else { s };
    let indent_str = " ".repeat(entry_col + 2);

    let mut out =
        String::with_capacity(s.len() + 8 + indent_str.len() * (body.matches('\n').count() + 1));
    out.push('|');
    if !trailing_nl {
        // Strip chomping indicator removes any trailing newlines, so
        // we can faithfully encode the no-trailing-newline case.
        out.push('-');
    }
    out.push('\n');
    let mut first = true;
    for line in body.split('\n') {
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(&indent_str);
        out.push_str(line);
    }
    // `replace_span` pastes the fragment in place of the value
    // bytes only — the trailing line break that separates this
    // entry from the next is already in the surrounding source.
    out
}

/// The column of the mapping key on the line starting at `line_start`:
/// past the indentation and past any `- ` sequence indicators, which
/// own the columns before a key on a `- key: value` line.
pub(super) fn key_column(source: &str, line_start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = line_start;
    loop {
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'-' && matches!(bytes.get(i + 1), Some(b' ' | b'\t')) {
            i += 1;
            continue;
        }
        break;
    }
    i - line_start
}

/// Compute the column (zero-based) of the first non-whitespace byte
/// on the line that contains `pos` in `source`. For
/// `  version: 0.0.1\n` with `pos` at the value scalar's start,
/// returns 2.
pub(super) fn entry_indent_column(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let line_start = start_of_line(source, pos);
    let mut col = line_start;
    while col < bytes.len() && (bytes[col] == b' ' || bytes[col] == b'\t') {
        col += 1;
    }
    col - line_start
}

/// [`is_plain_safe`] for a leaf inside a flow collection, where `,`
/// `[` `]` `{` `}` end or nest a collection wherever they appear in a
/// plain scalar (YAML 1.2 §7.3.3, `ns-plain-safe(c)`), not only at
/// the first byte. `m: {a: x, y}` written for the string `x, y` reads
/// back as two entries; `{a: x {y}}` does not parse at all (#332).
pub(in crate::cst) fn is_plain_safe_in_flow(s: &str) -> bool {
    is_plain_safe(s) && !crate::ser::has_flow_indicator(s)
}

/// `true` if `s` can be safely emitted as a YAML plain scalar without
/// being misparsed as a different type (bool, null, number) or
/// triggering a structural indicator. Conservative — when in doubt,
/// the caller falls back to a quoted style.
pub(in crate::cst) fn is_plain_safe(s: &str) -> bool {
    let bytes = s.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    // A scalar starting with `...` at column 0 reads as the
    // document-end marker (`-`-leading strings are caught by the
    // first-byte check; `...` needs its own).
    !needs_escape(s)
        && !is_reserved_scalar(s)
        && !looks_like_number(s)
        && !s.starts_with("...")
        && !is_plain_indicator(first)
        && !is_bad_plain_end(last)
        && !breaks_plain_scalar(bytes)
}

/// NEL/LS/PS read back as line breaks; only double-quoted escapes
/// carry them (#335). A `\r` is caught by [`breaks_plain_scalar`].
/// The rest of the C1 block and the non-characters are outside
/// `c-printable` and need a double-quoted hex escape (#379).
fn needs_escape(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
        ) || ('\u{80}'..='\u{9f}').contains(&c)
    })
}

/// Reserved scalars that resolve to non-string types.
fn is_reserved_scalar(s: &str) -> bool {
    matches!(
        s,
        "null"
            | "Null"
            | "NULL"
            | "~"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "yes"
            | "Yes"
            | "YES"
            | "no"
            | "No"
            | "NO"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
    )
}

/// A plain scalar cannot start with a structural, flow or quote
/// indicator, or with white space.
const fn is_plain_indicator(first: u8) -> bool {
    matches!(
        first,
        b'-' | b'?'
            | b':'
            | b','
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'#'
            | b'&'
            | b'*'
            | b'!'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'%'
            | b'@'
            | b'`'
            | b' '
            | b'\t'
    )
}

/// A plain scalar cannot end with white space, or with `:`. A colon
/// at the very end has no following byte for [`breaks_plain_scalar`]
/// to catch, and in block context a trailing colon reads as a mapping
/// indicator, so
///
/// ```text
/// a: a:
/// ```
///
/// does not parse. Found by the `set_value` round-trip property test,
/// which proptest minimised to `"a:"`.
const fn is_bad_plain_end(last: u8) -> bool {
    matches!(last, b' ' | b'\t' | b':')
}

/// Line breaks and control characters, and the `: ` and ` #` pairs
/// that terminate plain scalars in block context.
fn breaks_plain_scalar(bytes: &[u8]) -> bool {
    let mut prev: u8 = 0;
    for &b in bytes {
        if b < 0x20 || b == 0x7F {
            return true;
        }
        if b == b' ' && prev == b':' {
            return true;
        }
        if b == b'#' && prev == b' ' {
            return true;
        }
        prev = b;
    }
    false
}

pub(super) fn looks_like_number(s: &str) -> bool {
    // Leading sign or digit makes it a number candidate.
    let mut chars = s.chars();
    let first = match chars.next() {
        Some(c) => c,
        None => return false,
    };
    let candidate = matches!(first, '-' | '+' | '.') || first.is_ascii_digit();
    if !candidate {
        return false;
    }
    // Defer the actual parse to `Number`'s integer/float resolvers via
    // the streaming scalar resolver (which is the source of truth for
    // what the parser would treat as a number).
    let scalar = crate::streaming::resolve_plain_ext(s, false, false, false, false, false, false);
    match scalar {
        crate::streaming::Scalar::Int(_) | crate::streaming::Scalar::Float(_) => true,
        #[cfg(feature = "lossless-u64")]
        crate::streaming::Scalar::Uint(_) => true,
        _ => false,
    }
}

pub(in crate::cst) fn format_single_quoted(s: &str) -> String {
    // YAML 1.2 §7.3.3: single quote is the only escape — `''` for `'`.
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub(in crate::cst) fn format_double_quoted(s: &str) -> String {
    // YAML 1.2 §5.7 + §7.3.2: standard JSON-like escapes plus the
    // YAML extras (`\0`, `\a`, `\v`, `\e`, `\N`, `\_`, `\L`, `\P`).
    // For Phase 2B we emit the JSON-compatible subset; the others
    // are unnecessary for round-tripping textual content and would
    // complicate the diff if we surface them.
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0085}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            // A raw BOM must never reach the output — the reader
            // rejects one inside a document (§5.2).
            '\u{feff}' => out.push_str("\\uFEFF"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            // C0, DEL, the C1 block (NEL is matched above) and the two
            // non-characters: none is in `c-printable` (§5.1), and
            // this crate's reader takes them raw while libyaml-based
            // tools refuse the document (#379).
            c if (c as u32) < 0x20
                || ('\u{7f}'..='\u{9f}').contains(&c)
                || matches!(c, '\u{fffe}' | '\u{ffff}') =>
            {
                let _ = write!(&mut out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
