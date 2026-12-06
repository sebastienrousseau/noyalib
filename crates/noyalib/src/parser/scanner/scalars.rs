//! Scalar scanning for the YAML scanner: plain, single/double-quoted
//! (with escape decoding). Literal and folded block scalars live in
//! `block_scalars.rs`.
//!
//! These are methods of [`super::Scanner`], split into their own file
//! as a second `impl` block to keep scanner.rs navigable. A child
//! module can read the parent `Scanner`'s private fields, so the move
//! is purely organisational.

// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

use super::ascii::is_printable_ascii;
use super::{ScalarStyle, ScanError, ScanResult, Scanner, TokenKind};
use crate::prelude::*;

/// U+FEFF, the byte order mark, in UTF-8.
pub(super) const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

impl Scanner<'_> {
    // ── Scalars ──────────────────────────────────────────────────────────

    /// Distance from `self.pos` to the first line break, or to the first
    /// `#` preceded by a blank (a comment), whichever comes first, and
    /// whether that terminator is a line break. Without one, the distance
    /// to the end of input and `false`.
    ///
    /// The answer is memoised: a later call at a position between the
    /// memo's start and its terminator has the same terminator, because
    /// no break or comment lies in between. A `#` exactly at the call
    /// position is not a comment for that call (it has no preceding byte
    /// in the slice), so a memo ending on such a `#` is not reused there.
    pub(super) fn plain_line_end(&mut self) -> (usize, bool) {
        let pos = self.pos;
        let (from, end, is_break) = self.line_end_memo;
        let reusable =
            from <= pos && (pos < end || (pos == end && (is_break || end == self.input.len())));
        if !reusable {
            let (rel, brk) = Self::scan_line_end(&self.input[pos..]);
            #[cfg(test)]
            {
                self.plain_line_bytes += rel + usize::from(pos + rel < self.input.len());
            }
            self.line_end_memo = (pos, pos + rel, brk);
        }
        let (_, end, is_break) = self.line_end_memo;
        (end - pos, is_break)
    }

    /// Uncached form of [`Self::plain_line_end`] over `remaining`.
    pub(super) fn scan_line_end(remaining: &[u8]) -> (usize, bool) {
        let mut offset = 0;
        while let Some(p) = memchr::memchr3(b'\n', b'\r', b'#', &remaining[offset..]) {
            let abs = offset + p;
            if remaining[abs] != b'#' {
                return (abs, true);
            }
            // Only a comment if preceded by whitespace.
            if abs > 0 && Self::is_blank(remaining[abs - 1]) {
                return (abs, false);
            }
            offset = abs + 1;
        }
        (remaining.len(), false)
    }

    pub(super) fn fetch_plain_scalar(&mut self) -> ScanResult<()> {
        self.save_simple_key();
        self.simple_key_allowed = false;
        self.mark = self.pos;

        if self.try_plain_single_line()? {
            return Ok(());
        }
        self.scan_plain_multiline()
    }

    /// ── Fast path: single-line plain scalar (no line folding) ────
    /// Most scalars in real YAML are single-line values like `key: value`.
    /// Detect this case and emit directly from the input slice without
    /// allocating `whitespace` or entering the multiline folding loop.
    /// Returns `false`, having consumed nothing, when the scalar may
    /// continue on the next line.
    fn try_plain_single_line(&mut self) -> ScanResult<bool> {
        // Find first line break or comment. A `#` is only a comment
        // when preceded by whitespace (YAML 1.2 rule).
        let (search_end, ends_on_break) = self.plain_line_end();
        let is_single_line = !ends_on_break;
        let remaining = &self.input[self.pos..];
        let len = Self::plain_line_len(remaining, search_end, self.flow_level > 0);

        // The fast path can also fire when the scalar terminates
        // before the next newline (e.g. on a `:`, trailing
        // whitespace, or comment), even though `is_single_line`
        // was flipped to `false` because *some* newline exists
        // farther down the input. The line-folding slow path is
        // only required when the scalar runs right up to the
        // newline and might continue on the next line — i.e.
        // `len == search_end` *and* `search_end` landed on a
        // line break. Whenever `len < search_end` we know the
        // scalar is fully bounded on the current line, so the
        // input slice can be emitted directly as
        // `Cow::Borrowed`. This unblocks zero-copy
        // `Deserialize<'de> for &'de str` for the typical
        // `key: value\n` shape.
        let scalar_terminates_on_line = len < search_end;
        if !(is_single_line || scalar_terminates_on_line) || len == 0 {
            return Ok(false);
        }
        // Strip trailing inline whitespace before a flow
        // indicator (`}`, `]`, `,`). The inner-scan loop
        // folds those blanks into `len` (line ~2134 above)
        // because they may precede more content on the
        // current line. When they do not, the slow path
        // would emit just the content; mirror that here so
        // the borrowed slice matches the owned-buffer
        // result byte-for-byte. The scanner position still
        // advances past the whitespace so downstream tokens
        // line up.
        let mut content_len = len;
        while content_len > 0 && matches!(remaining[content_len - 1], b' ' | b'\t') {
            content_len -= 1;
        }
        if content_len == 0 {
            return Ok(false);
        }
        let s = Cow::Borrowed(self.slice_str(self.pos, self.pos + content_len));
        self.check_unquoted_printable(&s)?;
        self.advance_by(len);
        self.emit(TokenKind::Scalar(ScalarStyle::Plain, s));
        self.last_token_opens_block = false;
        Ok(true)
    }

    /// How far the plain scalar at the start of `remaining` runs on its
    /// line, `search_end` being the first line break or comment.
    ///
    /// Hot-path SIMD: every byte that isn't in the boundary
    /// candidate set just increments `len` after the existing
    /// checks — those bytes are pure scalar interior. Skip
    /// straight to the next candidate byte via the SIMD-routed
    /// `clean_prefix_len` (memchr arity 1/2/3, SWAR for 4+);
    /// the per-candidate state-dependent rules below stay
    /// unchanged. Pure additive optimisation — semantics are
    /// bit-exact with the byte-by-byte loop.
    fn plain_line_len(remaining: &[u8], search_end: usize, in_flow: bool) -> usize {
        let candidate_set: &[u8] = if in_flow { b": \t,[]{}" } else { b": \t" };
        let mut len = 0;
        while len < search_end {
            let skip = crate::simd::clean_prefix_len(&remaining[len..search_end], candidate_set);
            len += skip;
            if len >= search_end {
                break;
            }
            let c = remaining[len];
            if c == b':' && Self::colon_ends_plain(remaining, len, in_flow) {
                break;
            }
            if in_flow && matches!(c, b',' | b'[' | b']' | b'{' | b'}') {
                break;
            }
            if c == b' ' || c == b'\t' {
                match Self::classify_blank_run(remaining, len, in_flow) {
                    BlankRun::End => break,
                    BlankRun::ToBreak(j) => {
                        len = j;
                        break;
                    }
                    BlankRun::Inner(j) => {
                        len = j;
                        continue;
                    }
                }
            }
            len += 1;
        }
        len
    }

    /// A `:` at `at` ends a plain scalar when a blank, a break, the end
    /// of input or (in flow) a flow indicator follows it.
    ///
    /// End of input terminates a plain scalar exactly as a space or a
    /// line break does, so `a:` is the mapping `{a: null}` and not the
    /// scalar `"a:"`. Substituting a NUL for the absent byte did not do
    /// that: NUL is not in IS_BLANK_OR_BREAK, so the scalar swallowed
    /// the colon.
    fn colon_ends_plain(remaining: &[u8], at: usize, in_flow: bool) -> bool {
        let Some(&next) = remaining.get(at + 1) else {
            return true;
        };
        Self::is_blank_or_break(next) || (in_flow && matches!(next, b',' | b']' | b'}'))
    }

    /// Classify the run of blanks starting at `start` on a plain
    /// scalar's line by what follows it.
    fn classify_blank_run(remaining: &[u8], start: usize, in_flow: bool) -> BlankRun {
        let mut j = start + 1;
        while j < remaining.len() && (remaining[j] == b' ' || remaining[j] == b'\t') {
            j += 1;
        }
        if j >= remaining.len() || remaining[j] == b'#' {
            // Trailing whitespace — trim and break
            return BlankRun::End;
        }
        if Self::is_break(remaining[j]) {
            // Blanks before a break do not end the scalar: the next line
            // may continue it. Run to the break and let the folding path
            // decide and trim.
            return BlankRun::ToBreak(j);
        }
        if remaining[j] == b':' && Self::colon_ends_plain(remaining, j, in_flow) {
            return BlankRun::End;
        }
        BlankRun::Inner(j)
    }

    /// ── Slow path: multiline plain scalar with line folding ──────
    fn scan_plain_multiline(&mut self) -> ScanResult<()> {
        let scalar_start = self.pos;
        let mut content_end = self.pos;
        let mut fold = PlainFold::new();
        let indent = self.indent + 1;
        let in_flow = self.flow_level > 0;

        loop {
            // Skip to the end of the current run — scan directly from the
            // byte slice for cache-line-friendly sequential access.
            let length = self.plain_run_len(in_flow);

            if length == 0 && !fold.leading_blanks {
                break;
            }

            // Append characters.
            if length > 0 {
                fold.join(self.slice_str(self.pos, self.pos + length));
                self.advance_by(length);
                content_end = self.pos;
            }

            // Skip whitespace/newlines between plain scalar content.
            if !Self::is_blank_or_break(self.peek())
                || self.skip_plain_separation(&mut fold, indent)?
            {
                break;
            }
        }

        if fold.string.is_empty() {
            return Err(self.error("unexpected character in YAML stream"));
        }

        // If the plain scalar ended with the scanner at a new line in block
        // context (e.g. the value was followed by a newline that was consumed
        // during line folding), simple keys must be allowed again so that a
        // following key at the same indent level can be recognised.
        if self.flow_level == 0 && fold.leading_blanks {
            self.simple_key_allowed = true;
        }

        // Borrow when the entire scalar is a single contiguous run of
        // input bytes (no line-folding synthesis). Else fall back to
        // the owned buffer that was accumulated above.
        let value = if fold.single_chunk {
            Cow::Borrowed(self.slice_str(scalar_start, content_end))
        } else {
            Cow::Owned(fold.string)
        };
        self.check_unquoted_printable(&value)?;
        self.emit(TokenKind::Scalar(ScalarStyle::Plain, value));
        self.last_token_opens_block = false;
        Ok(())
    }

    /// Length of the run of plain scalar content at the cursor, up to a
    /// blank, a break, a value indicator, a comment or a document marker.
    fn plain_run_len(&self, in_flow: bool) -> usize {
        let remaining = &self.input[self.pos..];
        let mut length = 0;
        while length < remaining.len() {
            let c = remaining[length];

            // Check for ':' followed by blank/flow-indicator.
            // See the fast path above: end of input terminates the
            // scalar and leaves the colon to be scanned as a value
            // indicator.
            if c == b':' && Self::colon_ends_plain(remaining, length, in_flow) {
                break;
            }

            if in_flow && matches!(c, b',' | b'[' | b']' | b'{' | b'}') {
                break;
            }

            if Self::is_blank_or_break(c) {
                break;
            }
            // `#` is a comment indicator when preceded by whitespace, or
            // at the start of a content segment (where prior whitespace
            // was already consumed by the outer loop).
            if c == b'#' && (length == 0 || Self::is_blank(remaining[length - 1])) {
                break;
            }

            // Check for document indicators at start of line.
            if length == 0
                && self.column() == 0
                && (self.at_plain_document_marker(c) || self.line_start_bom_ends_scalar(remaining))
            {
                break;
            }

            length += 1;
        }
        length
    }

    /// A BOM opening a line ends a plain scalar in the default profile:
    /// it opens the next document's prefix or is refused (§5.2). The
    /// `serde_yaml` profile reads it as text that continues the scalar,
    /// as libyaml does, which knows no BOM after the stream start.
    fn line_start_bom_ends_scalar(&self, remaining: &[u8]) -> bool {
        !self.bom_in_text && remaining.starts_with(&BOM)
    }

    /// Whether `c` at the cursor starts a `---` or `...` document marker.
    fn at_plain_document_marker(&self, c: u8) -> bool {
        (c == b'-' || c == b'.')
            && self.peek_at(1) == c
            && self.peek_at(2) == c
            && (self.pos + 3 >= self.input.len() || Self::is_blank_or_break(self.peek_at(3)))
    }

    /// Consume the blanks and breaks after a run of plain content into
    /// `fold`. Returns `true` when a break leaves the next line below the
    /// scalar's indentation, which ends it.
    fn skip_plain_separation(&mut self, fold: &mut PlainFold, indent: i32) -> ScanResult<bool> {
        fold.whitespace.clear();

        // Consume blanks and breaks.
        while Self::is_blank(self.peek()) {
            fold.whitespace.push(self.peek() as char);
            self.advance();
        }

        if !Self::is_break(self.peek()) {
            // else: inline blanks between words — continue scanning.
            return Ok(false);
        }
        fold.leading_blanks = true;
        fold.whitespace.clear();
        // Consume runs of `break (blanks? break)*` so a line that
        // is only whitespace between two breaks is recorded as an
        // empty line (one extra `\n` in `whitespace`) rather than
        // collapsed silently. Mirrors quoted-scalar handling.
        loop {
            let c = self.peek();
            if c == b'\r' && self.peek_at(1) == b'\n' {
                fold.whitespace.push('\n');
                self.advance_by(2);
            } else {
                fold.whitespace.push('\n');
                self.advance();
            }
            self.check_flow_continuation_indent(self.pos, false)?;
            self.skip_plain_line_prefix(indent)?;
            if !Self::is_break(self.peek()) {
                break;
            }
        }

        Ok(self.flow_level == 0 && (self.column() as i32) < indent)
    }

    /// Tabs separate content only after the required indentation spaces.
    fn skip_plain_line_prefix(&mut self, indent: i32) -> ScanResult<()> {
        let mut tab_in_indent = None;
        while Self::is_blank(self.peek()) {
            if self.peek() == b'\t' && (self.column() as i32) < indent {
                let _ = tab_in_indent.get_or_insert(self.pos);
            }
            self.advance();
        }
        // Blank and comment lines have no content indentation to satisfy.
        if self.flow_level == 0
            && !self.is_eof()
            && !Self::is_break(self.peek())
            && self.peek() != b'#'
            && let Some(index) = tab_in_indent
        {
            return Err(ScanError {
                message: Cow::Borrowed("tab characters are not allowed as indentation"),
                index,
            });
        }
        Ok(())
    }

    /// Reject raw control characters in captured scalar content
    /// (§5.1 `c-printable`: TAB is the only permitted ASCII control;
    /// the line breaks are folded into `\n` before this runs, and DEL
    /// is excluded like the tag scanner does). The scanner previously
    /// accepted a raw NUL as scalar content (`a: b\0c` parsed), and a
    /// value round-tripped through the serializer could then change
    /// meaning (found by fuzz_roundtrip). Raw controls in
    /// *double*-quoted scalars are deliberately not funnelled through
    /// this check — their decoded text legitimately contains controls
    /// produced by escapes.
    ///
    /// One pass over the finished text with a byte-level predicate —
    /// branch-free enough for LLVM to vectorise, and outside the
    /// scanner's per-byte hot loops.
    pub(super) fn check_scalar_printable(&self, s: &str) -> ScanResult<()> {
        if s.bytes().any(Self::is_raw_control) {
            return Err(self.scalar_source_error(
                "scalar contains a raw control character — YAML content is limited to \
                 printable characters (use an escape in a double-quoted scalar)",
            ));
        }
        Ok(())
    }

    /// A refusal of the scalar just scanned, placed at its first
    /// non-printable character in the source rather than where the
    /// scanner stopped reading, as [`Self::unquoted_bom_error`] does
    /// for a BOM (#552). The source still holds the `\r` of a CRLF
    /// break that the finished text folded away, so `\r` is skipped.
    fn scalar_source_error(&self, msg: &'static str) -> ScanError {
        let start = self.mark.min(self.pos);
        let source = &self.input[start..self.pos];
        let raw = source
            .iter()
            .position(|&b| b != b'\r' && Self::is_raw_control(b));
        let at = raw
            .into_iter()
            .chain(Self::first_non_printable_unicode(source))
            .min();
        ScanError {
            message: Cow::Borrowed(msg),
            index: at.map_or(self.pos, |at| start + at),
        }
    }

    /// Unquoted YAML content uses c-printable, unlike JSON-compatible quotes.
    pub(super) fn check_unquoted_printable(&self, s: &str) -> ScanResult<()> {
        // Nearly every plain scalar is printable ASCII, which passes
        // both checks below; screening for it a word at a time keeps
        // the per-scalar cost off the YAML hot path.
        if is_printable_ascii(s.as_bytes()) {
            return Ok(());
        }
        self.check_scalar_printable(s)?;
        // One pass over the lead bytes of every multi-byte character
        // that can be excluded: C1 controls, U+FFFE/FFFF and the BOM.
        let bytes = s.as_bytes();
        for at in memchr::memchr2_iter(0xc2, 0xef, bytes) {
            if Self::is_non_printable_unicode_prefix(&bytes[at..]) {
                return Err(
                    self.scalar_source_error("scalar contains a non-printable Unicode character")
                );
            }
            if !self.bom_in_text && bytes[at..].starts_with(&BOM) {
                return Err(self.unquoted_bom_error());
            }
        }
        Ok(())
    }

    /// The refusal of a BOM in the unquoted scalar just scanned, placed
    /// at the BOM in the scalar's source rather than where the scanner
    /// stopped reading (a plain scalar looks past its line break).
    fn unquoted_bom_error(&self) -> ScanError {
        let start = self.mark.min(self.pos);
        ScanError {
            message: Cow::Borrowed(
                "byte order mark inside an unquoted scalar: YAML 1.2 keeps one only in a \
                 quoted scalar or a document prefix",
            ),
            index: Self::find_bom(&self.input[start..self.pos]).map_or(self.pos, |at| start + at),
        }
    }

    /// YAML 1.2.2 production 27 leaves the byte order mark out of
    /// `nb-char`, the text of plain and block scalars and comments;
    /// only quoted scalars (`nb-json`) and a document prefix hold one.
    /// The `serde_yaml` profile reads it as text, as libyaml does.
    /// `bytes` starts at input offset `base`; the error names the BOM.
    pub(super) fn check_no_text_bom(
        &self,
        bytes: &[u8],
        base: usize,
        msg: &'static str,
    ) -> ScanResult<()> {
        match Self::find_bom(bytes) {
            Some(at) if !self.bom_in_text => Err(ScanError {
                message: Cow::Borrowed(msg),
                index: base + at,
            }),
            _ => Ok(()),
        }
    }

    /// Offset of the first UTF-8 byte order mark in `bytes`.
    fn find_bom(bytes: &[u8]) -> Option<usize> {
        memchr::memchr_iter(0xef, bytes).find(|&i| bytes[i..].starts_with(&BOM))
    }

    /// Comment text (§6.6 `c-nb-comment-text`) is `nb-char`: printable,
    /// and without a byte order mark outside the `serde_yaml` profile.
    /// `bytes` starts at the cursor.
    pub(super) fn check_comment_text(&self, bytes: &[u8]) -> ScanResult<()> {
        if let Some(at) = Self::first_non_printable(bytes) {
            return Err(ScanError {
                message: Cow::Borrowed(
                    "comment contains a raw control character — YAML content is limited to \
                     printable characters",
                ),
                index: self.pos + at,
            });
        }
        self.check_no_text_bom(
            bytes,
            self.pos,
            "byte order mark inside a comment: YAML 1.2 keeps one only in a quoted \
             scalar or a document prefix",
        )
    }

    pub(super) fn is_non_printable_unicode_prefix(bytes: &[u8]) -> bool {
        matches!(bytes,
            [0xc2, 0x80..=0x84 | 0x86..=0x9f, ..]
            | [0xef, 0xbf, 0xbe | 0xbf, ..])
    }

    fn first_non_printable_unicode(bytes: &[u8]) -> Option<usize> {
        memchr::memchr2_iter(0xc2, 0xef, bytes)
            .find(|&offset| Self::is_non_printable_unicode_prefix(&bytes[offset..]))
    }

    pub(super) fn first_non_printable(bytes: &[u8]) -> Option<usize> {
        bytes
            .iter()
            .position(|&b| Self::is_raw_control(b))
            .into_iter()
            .chain(Self::first_non_printable_unicode(bytes))
            .min()
    }

    /// A C0 control character other than tab and line feed, or DEL:
    /// outside c-printable (YAML 1.2.2 §5.1) and never valid raw.
    pub(super) fn is_raw_control(b: u8) -> bool {
        (b < 0x20 && b != b'\t' && b != b'\n') || b == 0x7f
    }

    pub(super) fn fetch_quoted_scalar(&mut self, double: bool) -> ScanResult<()> {
        // Quoted scalars are JSON-like: mark for adjacent value detection.
        self.save_simple_key_ext(true);
        self.simple_key_allowed = false;
        self.mark = self.pos;

        let string = if double {
            self.scan_double_quoted_scalar()?
        } else {
            let s = self.scan_single_quoted_scalar()?;
            // Single-quoted style has no escapes ('' aside), so the
            // decoded text mirrors the raw bytes — the printable rule
            // applies to it exactly as to a plain scalar.
            self.check_scalar_printable(&s)?;
            s
        };

        let style = if double {
            ScalarStyle::DoubleQuoted
        } else {
            ScalarStyle::SingleQuoted
        };
        self.emit(TokenKind::Scalar(style, Cow::Owned(string)));
        self.last_token_opens_block = false;
        // Both single- and double-quoted scalars are JSON-like nodes:
        // a following `:` is an adjacent value indicator in flow context.
        if self.flow_level > 0 {
            self.adjacent_value_allowed = true;
        }
        Ok(())
    }

    fn scan_single_quoted_scalar(&mut self) -> ScanResult<String> {
        self.advance(); // skip opening '

        let mut string = String::new();
        let mut whitespace = String::new();
        let mut leading_break = false;

        loop {
            if self.is_eof() {
                return Err(self.error("unterminated single-quoted string"));
            }

            match self.peek() {
                b'\'' => {
                    if self.peek_at(1) == b'\'' {
                        // Escaped single quote — flush pending fold/buffered whitespace.
                        if leading_break {
                            if whitespace.is_empty() {
                                string.push(' ');
                            } else {
                                string.push_str(&whitespace);
                            }
                            leading_break = false;
                        } else if !whitespace.is_empty() {
                            string.push_str(&whitespace);
                        }
                        whitespace.clear();
                        string.push('\'');
                        self.advance_by(2);
                    } else {
                        // End of string. Flush pending fold; trailing
                        // whitespace before the close-quote on the same
                        // line is preserved (mirrors double-quoted).
                        if leading_break {
                            if whitespace.is_empty() {
                                string.push(' ');
                            } else {
                                string.push_str(&whitespace);
                            }
                        } else if !whitespace.is_empty() {
                            string.push_str(&whitespace);
                        }
                        self.advance();
                        return Ok(string);
                    }
                }
                c if Self::is_break(c) => {
                    // Per YAML 1.2.2 §7.3.2: trailing whitespace before a
                    // break is stripped, and an empty line between content
                    // contributes a preserved `\n`. Mirrors the
                    // double-quoted handler — each break is processed in
                    // its own iteration so blanks-between-breaks are
                    // recognised as empty lines.
                    if leading_break {
                        whitespace.push('\n');
                    } else {
                        whitespace.clear();
                        leading_break = true;
                    }

                    if self.peek() == b'\r' && self.peek_at(1) == b'\n' {
                        self.advance_by(2);
                    } else {
                        self.advance();
                    }

                    self.reject_doc_marker_in_quoted("single-quoted")?;

                    while Self::is_blank(self.peek()) {
                        self.advance();
                    }

                    self.require_quoted_continuation_indent("single-quoted")?;
                }
                _ => {
                    // Flush any pending fold/whitespace before content.
                    if leading_break {
                        if whitespace.is_empty() {
                            string.push(' ');
                        } else {
                            string.push_str(&whitespace);
                        }
                        whitespace.clear();
                        leading_break = false;
                    } else if !whitespace.is_empty() {
                        string.push_str(&whitespace);
                        whitespace.clear();
                    }

                    // Spaces and tabs adjacent to a break or close-quote
                    // are buffered as candidate-trailing-whitespace; spaces
                    // adjacent to content are flushed and read inline.
                    if Self::is_blank(self.peek()) {
                        let start = self.pos;
                        while Self::is_blank(self.peek()) {
                            self.advance();
                        }
                        if Self::is_break(self.peek()) || self.peek() == b'\'' {
                            whitespace.push_str(self.slice_str(start, self.pos));
                            continue;
                        }
                        string.push_str(self.slice_str(start, self.pos));
                    } else {
                        // Bulk-copy a content run up to the next interesting
                        // byte. All needles are ASCII (<0x80) so they never
                        // appear as UTF-8 continuation bytes — slicing on
                        // a needle hit is always char-boundary safe.
                        let start = self.pos;
                        let len =
                            crate::simd::clean_prefix_len(&self.input[self.pos..], b"'\n\r \t");
                        let len = if len == 0 { 1 } else { len };
                        self.advance_by(len);
                        string.push_str(self.slice_str(start, self.pos));
                    }
                }
            }
        }
    }

    fn scan_double_quoted_scalar(&mut self) -> ScanResult<String> {
        self.advance(); // skip opening "

        let mut string = String::new();
        let mut fold = QuotedFold::default();

        loop {
            if self.is_eof() {
                return Err(self.error("unterminated double-quoted string"));
            }

            match self.peek() {
                b'"' => {
                    // Flush any pending whitespace before closing.
                    fold.flush(&mut string);
                    self.advance();
                    return Ok(string);
                }
                b'\\' => {
                    // Flush pending whitespace.
                    fold.flush(&mut string);
                    self.scan_double_escape(&mut string, &mut fold)?;
                }
                c if Self::is_break(c) => self.scan_double_break(&mut fold)?,
                _ => {
                    fold.flush(&mut string);
                    self.scan_double_content(&mut string, &mut fold)?;
                }
            }
        }
    }

    /// Read an escape sequence after its `\`, appending its character to
    /// `string`, or recording an escaped line break in `fold`.
    fn scan_double_escape(&mut self, string: &mut String, fold: &mut QuotedFold) -> ScanResult<()> {
        self.advance(); // skip '\'
        if self.is_eof() {
            return Err(self.error("unexpected end of input in escape sequence"));
        }
        let escaped = self.peek();
        self.advance();
        match escaped {
            b'0' => string.push('\0'),
            b'a' => string.push('\x07'),
            b'b' => string.push('\x08'),
            b't' | b'\t' => string.push('\t'),
            b'n' => string.push('\n'),
            b'v' => string.push('\x0B'),
            b'f' => string.push('\x0C'),
            b'r' => string.push('\r'),
            b'e' => string.push('\x1B'),
            b' ' => string.push(' '),
            b'"' => string.push('"'),
            b'/' => string.push('/'),
            b'\\' => string.push('\\'),
            b'N' => string.push('\u{0085}'), // NEL
            b'_' => string.push('\u{00A0}'), // NBSP
            b'L' => string.push('\u{2028}'), // LS
            b'P' => string.push('\u{2029}'), // PS
            b'x' => {
                let ch = self.scan_hex_escape(2)?;
                string.push(ch);
            }
            b'u' => {
                // JSON-style UTF-16 surrogate pair escape:
                // `𝄞` encodes U+1D11E (𝄞). When
                // we see a high surrogate, peek for a
                // following `\uXXXX` low surrogate and pair
                // them. Lone or reversed surrogates fall
                // through to `scan_hex_escape_pair`'s
                // existing rejection path.
                let ch = self.scan_unicode_4()?;
                string.push(ch);
            }
            b'U' => {
                let ch = self.scan_hex_escape(8)?;
                string.push(ch);
            }
            b'\r' | b'\n' => {
                // Line break escape (s-double-escaped, YAML 1.2.2
                // §7.3.1): the break itself is excluded content, and
                // each empty line after it is a line feed, not a fold.
                if escaped == b'\r' && self.peek() == b'\n' {
                    self.advance();
                }
                // A document marker still starts the next line, as after
                // an unescaped break (found by fuzz_serde_yaml_compat).
                self.reject_doc_marker_in_quoted("double-quoted")?;
                // Skip leading whitespace on next line.
                while Self::is_blank(self.peek()) {
                    self.advance();
                }
                fold.leading_break = true;
                fold.escaped_break = true;
            }
            _ => {
                return Err(ScanError {
                    message: Cow::Owned(format!(
                        "unknown escape character '\\{}'",
                        escaped as char
                    )),
                    index: self.pos - 1,
                });
            }
        }
        Ok(())
    }

    /// Consume a line break inside a double-quoted scalar and the next
    /// line's leading blanks, recording the break in `fold`.
    fn scan_double_break(&mut self, fold: &mut QuotedFold) -> ScanResult<()> {
        // Line folding in double-quoted scalars per YAML 1.2.2
        // §7.3.2 / §6.5: trailing whitespace before a break is
        // stripped; an "empty line" (a line containing only
        // whitespace, *or* nothing) between content lines
        // contributes a preserved `\n`. Each break is handled
        // in its own loop iteration so blanks-between-breaks
        // are recognised as empty lines.
        if fold.leading_break {
            // We're already in a break sequence — the previous
            // iteration ended on a break and its trailing
            // blanks have been consumed below. Reaching another
            // break means the line in between was empty.
            fold.whitespace.push('\n');
        } else {
            // First break of a sequence — discard any buffered
            // trailing whitespace before this break.
            fold.whitespace.clear();
            fold.leading_break = true;
        }

        if self.peek() == b'\r' && self.peek_at(1) == b'\n' {
            self.advance_by(2);
        } else {
            self.advance();
        }

        self.reject_doc_marker_in_quoted("double-quoted")?;

        // YAML 1.2.2 §6.1: only spaces count as
        // indentation. Count leading *spaces* before any
        // tab so the continuation-indent check uses the
        // space-only column, not `self.col` (which counts
        // tabs as columns and would mask a tab-as-indent
        // bug in DK95 sub-case 2).
        let space_indent = {
            let mut n = 0;
            while self.input.get(self.pos + n).copied() == Some(b' ') {
                n += 1;
            }
            n as i32
        };

        // Skip leading blanks on the new line.
        while Self::is_blank(self.peek()) {
            self.advance();
        }

        self.require_quoted_continuation_indent_spaces("double-quoted", space_indent)
    }

    /// Read a run of content (or of blanks) inside a double-quoted
    /// scalar into `string`; blanks that end the line wait in `fold`.
    fn scan_double_content(
        &mut self,
        string: &mut String,
        fold: &mut QuotedFold,
    ) -> ScanResult<()> {
        // Handle whitespace chars specially for folding.
        if Self::is_blank(self.peek()) {
            let start = self.pos;
            while Self::is_blank(self.peek()) {
                self.advance();
            }
            if Self::is_break(self.peek()) || self.peek() == b'"' || self.peek() == b'\\' {
                fold.whitespace.push_str(self.slice_str(start, self.pos));
                return Ok(());
            }
            string.push_str(self.slice_str(start, self.pos));
            return Ok(());
        }
        // Bulk-copy a content run up to the next interesting
        // byte. All needles are ASCII (<0x80) so they never
        // appear as UTF-8 continuation bytes — slicing on
        // a needle hit is always char-boundary safe.
        let start = self.pos;
        let len = crate::simd::clean_prefix_len(&self.input[self.pos..], b"\"\\\n\r \t");
        let len = if len == 0 { 1 } else { len };
        self.advance_by(len);
        let run = self.slice_str(start, self.pos);
        // §5.1 c-printable governs the raw stream:
        // controls reach a double-quoted scalar via
        // escapes, never as raw bytes (matches the
        // plain/single-quoted/block enforcement; found
        // by the serde_yaml parity fuzzer — libyaml
        // rejects them everywhere).
        if run.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(ScanError {
                message: Cow::Borrowed(
                    "double-quoted scalar contains a raw control character — \
                     use an escape (\\x.., \\u....) instead",
                ),
                index: start,
            });
        }
        string.push_str(run);
        Ok(())
    }

    fn scan_hex_escape(&mut self, digits: usize) -> ScanResult<char> {
        let start = self.pos;
        for _ in 0..digits {
            if self.is_eof() || !self.peek().is_ascii_hexdigit() {
                return Err(ScanError {
                    message: Cow::Owned(format!("expected {digits} hex digits in escape sequence")),
                    index: start,
                });
            }
            self.advance();
        }
        let hex_str = self.slice_str(start, self.pos);
        let code =
            u32::from_str_radix(hex_str, 16).map_err(|_| self.error("invalid hex escape"))?;
        char::from_u32(code).ok_or_else(|| ScanError {
            message: Cow::Owned(format!("invalid Unicode code point U+{code:04X}")),
            index: start,
        })
    }

    /// `\uXXXX` escape with JSON-style UTF-16 surrogate pairing.
    ///
    /// Reads four hex digits. If the value is a high surrogate
    /// (`U+D800..=U+DBFF`), peeks for an immediately-following
    /// `\uXXXX` low-surrogate (`U+DC00..=U+DFFF`) and combines the
    /// pair into a single supplementary-plane code point per the
    /// UTF-16 algorithm. A lone or reversed surrogate is rejected
    /// with the same error shape as a single bad `\uD800`.
    ///
    /// Lifted out of `scan_hex_escape` so the 2-digit (`\xXX`),
    /// 8-digit (`\UXXXXXXXX`), and tag-decode call sites keep the
    /// strict "no surrogate halves" invariant.
    fn scan_unicode_4(&mut self) -> ScanResult<char> {
        let start = self.pos;
        for _ in 0..4 {
            if self.is_eof() || !self.peek().is_ascii_hexdigit() {
                return Err(ScanError {
                    message: Cow::Owned("expected 4 hex digits in escape sequence".into()),
                    index: start,
                });
            }
            self.advance();
        }
        let hex_str = self.slice_str(start, self.pos);
        let code =
            u32::from_str_radix(hex_str, 16).map_err(|_| self.error("invalid hex escape"))?;

        // Fast path: not a surrogate at all.
        if let Some(ch) = char::from_u32(code) {
            return Ok(ch);
        }

        // Surrogate territory (U+D800..=U+DFFF).
        const HIGH_LO: u32 = 0xD800;
        const HIGH_HI: u32 = 0xDBFF;
        const LOW_LO: u32 = 0xDC00;
        const LOW_HI: u32 = 0xDFFF;

        if (HIGH_LO..=HIGH_HI).contains(&code) && self.peek() == b'\\' && self.peek_at(1) == b'u' {
            // Tentatively consume `\u`. If the following 4 digits do
            // not pair, error out at the original `\uD8XX` position.
            let pair_start = self.pos;
            self.advance_by(2);
            let low_start = self.pos;
            for _ in 0..4 {
                if self.is_eof() || !self.peek().is_ascii_hexdigit() {
                    return Err(ScanError {
                        message: Cow::Owned(
                            "high surrogate must be followed by a `\\uXXXX` low surrogate".into(),
                        ),
                        index: pair_start,
                    });
                }
                self.advance();
            }
            let low_hex = self.slice_str(low_start, self.pos);
            let low =
                u32::from_str_radix(low_hex, 16).map_err(|_| self.error("invalid hex escape"))?;
            if !(LOW_LO..=LOW_HI).contains(&low) {
                return Err(ScanError {
                    message: Cow::Owned(format!(
                        "high surrogate U+{code:04X} not followed by a low surrogate (got U+{low:04X})"
                    )),
                    index: pair_start,
                });
            }
            // High in [D800, DBFF] and low in [DC00, DFFF] yields
            // combined in [0x10000, 0x10FFFF] — always a valid
            // supplementary-plane code point, so `from_u32` cannot
            // return `None` here. `expect` documents the invariant.
            let combined = 0x10000 + ((code - HIGH_LO) << 10) + (low - LOW_LO);
            return Ok(char::from_u32(combined)
                .expect("surrogate pair math always yields a valid supplementary code point"));
        }

        // Lone surrogate (high without follow-up, or low surrogate
        // appearing first) — reject with the canonical error shape.
        Err(ScanError {
            message: Cow::Owned(format!("invalid Unicode code point U+{code:04X}")),
            index: start,
        })
    }
}

/// Whitespace a double-quoted scalar holds back until the next content
/// shows whether it folds.
#[derive(Default)]
struct QuotedFold {
    /// Trailing blanks of the current line, or the `\n` of each empty
    /// line in a break sequence.
    whitespace: String,
    /// A line break was crossed since the last content.
    leading_break: bool,
    /// That break was escaped (`\` at the end of the line): it adds
    /// nothing itself, so no folding space either.
    escaped_break: bool,
}

impl QuotedFold {
    /// Write the pending whitespace to `out` before more content: a
    /// lone unescaped break folds to a space, while the `\n` of empty
    /// lines and a line's blanks are kept as they are.
    fn flush(&mut self, out: &mut String) {
        if self.leading_break && self.whitespace.is_empty() {
            if !self.escaped_break {
                out.push(' ');
            }
        } else {
            out.push_str(&self.whitespace);
        }
        self.whitespace.clear();
        self.leading_break = false;
        self.escaped_break = false;
    }
}

/// What a run of blanks on a plain scalar's line leads to.
enum BlankRun {
    /// The end of input, a comment or a value indicator: the scalar
    /// ends before the blanks.
    End,
    /// A line break at this offset: the scalar may continue on the next
    /// line.
    ToBreak(usize),
    /// More content at this offset, so the blanks are part of the
    /// scalar.
    Inner(usize),
}

/// The text of a multi-line plain scalar and the whitespace held back
/// until the next run shows how it folds.
struct PlainFold {
    string: String,
    whitespace: String,
    leading_blanks: bool,
    /// Track whether the scalar is built from a single contiguous
    /// run of input bytes (no folded line breaks). If so we can
    /// emit `Cow::Borrowed(slice)` instead of allocating an owned
    /// `String`. Flipped to `false` the first time the
    /// line-folding branch synthesises a space / newline that
    /// does not exist verbatim in the input.
    single_chunk: bool,
}

impl PlainFold {
    fn new() -> Self {
        Self {
            string: String::new(),
            whitespace: String::new(),
            leading_blanks: false,
            single_chunk: true,
        }
    }

    /// Append the next run of content, after the whitespace held back.
    fn join(&mut self, run: &str) {
        if self.leading_blanks {
            // Crossing a line break and synthesising folded
            // whitespace means the emitted string no longer
            // matches the input slice byte-for-byte. Switch
            // to the owned-buffer path.
            self.single_chunk = false;
            // Handle line joins.
            if let Some(stripped) = self.whitespace.strip_prefix('\n') {
                if stripped.is_empty() {
                    self.string.push(' ');
                } else {
                    // Multiple line breaks.
                    self.string.push_str(stripped);
                }
            } else {
                self.string.push_str(&self.whitespace);
            }
            self.whitespace.clear();
        } else if !self.whitespace.is_empty() {
            // Inline whitespace — already part of the input
            // slice between the previous content_end and
            // self.pos, so `single_chunk` stays true.
            self.string.push_str(&self.whitespace);
            self.whitespace.clear();
        }
        self.string.push_str(run);
    }
}
