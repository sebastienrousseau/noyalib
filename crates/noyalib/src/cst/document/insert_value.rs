// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Appending and inserting typed values.

use super::*;

impl Document {
    /// Append `value` to the block sequence at `path`, formatted so it
    /// re-parses to exactly that value.
    ///
    /// The typed counterpart of [`Document::push_back`], which splices
    /// its `&str` verbatim: `push_back("items", "- x")` grows a nested
    /// sequence, where `push_back_value("items", "- x")` appends the
    /// *string* `"- x"`. Guarded by the same re-parse plus typed-value
    /// oracle as [`Document::insert_entry_value`].
    ///
    /// A **flow** sequence takes `, value` before its closing bracket
    /// instead of a new `- ` line, and `[]` receives its first member
    /// (#338); only single-line flow collections accept inserts.
    ///
    /// # Errors
    ///
    /// - `path` does not resolve to a sequence, or an empty **block**
    ///   sequence leaves no item to anchor indentation on.
    /// - The flow sequence at `path` spans more than one line.
    /// - The value has no auto-formatted spelling (see [`Emit::emit`]).
    /// - The splice would not re-parse, or fails the integrity check;
    ///   the document is left unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("items:\n  - one\n").unwrap();
    /// doc.push_back_value("items", "two: 2").unwrap();
    /// assert_eq!(doc.to_string(), "items:\n  - one\n  - \"two: 2\"\n");
    /// ```
    pub fn push_back_value<E: Emit + ?Sized>(&mut self, path: &str, value: &E) -> Result<()> {
        if let Err(e) = self.validate() {
            return Err(Error::Parse(format!(
                "push_back_value: the document does not parse, so `{path}` cannot be resolved \
                 ({e}); the document was left unchanged"
            )));
        }
        let expected_item = value.expected_value()?;
        let (expected, len) = {
            let cache = self.cache.borrow();
            let (doc_value, _) = cache.as_ref().expect("validate populated the cache");
            let len = sequence_len_at(doc_value, &parse_query_path(path), path)?;
            (
                expected_after_insert_item(doc_value, path, len, &expected_item)?,
                len,
            )
        };
        // A **flow** sequence — `[a, b]` or `[]` — takes `, value`
        // before the closing bracket instead of a new `- ` line (#338).
        if let Some((fs, fe)) = self.flow_collection_span(path, b'[') {
            self.refuse_multiline_flow("push_back_value", path, fs, fe)?;
            self.refuse_inside_aliased_anchor("push_back_value", path, fs)?;
            let rendered = Self::emit_flow_member(&expected_item)?;
            let member = if len == 0 {
                rendered
            } else {
                format!(", {rendered}")
            };
            let snapshot = self.clone();
            return self.guarded_item_splice(
                |doc| doc.replace_span(fe - 1, fe - 1, &member),
                &expected,
                &snapshot,
                &format!("push_back_value: appending to `{path}`"),
            );
        }
        if len == 0 {
            return Err(Error::Parse(format!(
                "push_back_value: the sequence at `{path}` is empty, so it has no item to \
                 anchor indentation on — use `set` with a fragment instead"
            )));
        }
        let (column, anchor_pos) = self.sequence_item_anchor(path, len - 1)?;
        self.refuse_inside_aliased_anchor("push_back_value", path, anchor_pos)?;
        let fragment = self.emit_sequence_item(value, column, path)?;

        let snapshot = self.clone();
        self.guarded_item_splice(
            |doc| doc.push_back(path, &fragment),
            &expected,
            &snapshot,
            &format!("push_back_value: appending to `{path}`"),
        )
    }

    /// Insert `value` immediately after the sequence item at
    /// `item_path` (e.g. `"items[1]"`), formatted so it re-parses to
    /// exactly that value.
    ///
    /// The typed counterpart of [`Document::insert_after`], guarded by
    /// the same re-parse plus typed-value oracle as
    /// [`Document::insert_entry_value`].
    ///
    /// Inside a single-line **flow** sequence the new member follows
    /// the addressed item's own span: `[a, b]` after item 0 becomes
    /// `[a, v, b]` (#338).
    ///
    /// # Errors
    ///
    /// - `item_path` does not end in an index, or does not resolve to
    ///   a sequence item.
    /// - The flow sequence spans more than one line.
    /// - The value has no auto-formatted spelling (see [`Emit::emit`]).
    /// - The splice would not re-parse, or fails the integrity check;
    ///   the document is left unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("items:\n  - one\n  - three\n").unwrap();
    /// doc.insert_after_value("items[0]", "two").unwrap();
    /// assert_eq!(doc.to_string(), "items:\n  - one\n  - two\n  - three\n");
    /// ```
    pub fn insert_after_value<E: Emit + ?Sized>(
        &mut self,
        item_path: &str,
        value: &E,
    ) -> Result<()> {
        if let Err(e) = self.validate() {
            return Err(Error::Parse(format!(
                "insert_after_value: the document does not parse, so `{item_path}` cannot be \
                 resolved ({e}); the document was left unchanged"
            )));
        }
        let segments = parse_query_path(item_path);
        let Some(&QuerySegment::Index(index)) = segments.last() else {
            return Err(Error::Parse(
                "insert_after_value: path must end with a sequence index, e.g. `items[2]`".into(),
            ));
        };
        let seq_path = sequence_parent_path(item_path);
        let expected_item = value.expected_value()?;
        let expected = {
            let cache = self.cache.borrow();
            let (doc_value, _) = cache.as_ref().expect("validate populated the cache");
            expected_after_insert_item(doc_value, &seq_path, index + 1, &expected_item)?
        };
        // Inside a **flow** sequence the new member follows the
        // addressed item's own span: `[a, b]` after item 0 becomes
        // `[a, v, b]` (#338).
        if let Some((fs, fe)) = self.flow_collection_span(&seq_path, b'[') {
            self.refuse_multiline_flow("insert_after_value", item_path, fs, fe)?;
            self.refuse_inside_aliased_anchor("insert_after_value", item_path, fs)?;
            let (_, item_end) = self
                .span_at(item_path)
                .ok_or_else(|| Error::Parse(format!("path not found: {item_path}")))?;
            let rendered = Self::emit_flow_member(&expected_item)?;
            let member = format!(", {rendered}");
            let snapshot = self.clone();
            return self.guarded_item_splice(
                |doc| doc.replace_span(item_end, item_end, &member),
                &expected,
                &snapshot,
                &format!("insert_after_value: inserting after `{item_path}`"),
            );
        }
        let (column, anchor_pos) = self.sequence_item_anchor(&seq_path, index)?;
        self.refuse_inside_aliased_anchor("insert_after_value", item_path, anchor_pos)?;
        let fragment = self.emit_sequence_item(value, column, &seq_path)?;

        let snapshot = self.clone();
        self.guarded_item_splice(
            |doc| doc.insert_after(item_path, &fragment),
            &expected,
            &snapshot,
            &format!("insert_after_value: inserting after `{item_path}`"),
        )
    }

    /// The span of the collection at `path` when it is spelled in
    /// **flow** style opening with `open` (`b'{'` or `b'['`), resolved
    /// through the loader's span tree. `None` for block collections
    /// and unresolvable paths. The span starts exactly at the opening
    /// bracket and ends after the closing one (#338).
    pub(super) fn flow_collection_span(&self, path: &str, open: u8) -> Option<(usize, usize)> {
        self.ensure_cache();
        let cache = self.cache.borrow();
        let (value, span_tree) = cache.as_ref().expect("caller validated the document");
        let segments = parse_query_path(path);
        let ((s, e), _) = resolve_span(value, span_tree, &segments)?;
        let s = content_start(&self.source, s, e);
        let (s, e) = trim_value_span(&self.source, s, e);
        let s = s + self.source[s..e].bytes().take_while(|&b| b == b' ').count();
        let close = if open == b'{' { b'}' } else { b']' };
        (self.source.as_bytes().get(s) == Some(&open)
            && e > s
            && self.source.as_bytes().get(e - 1) == Some(&close))
        .then_some((s, e))
    }

    /// The one refusal every single-line flow splice shares: a flow
    /// collection spread over several lines has separators this module
    /// cannot see from the span alone, so an insert there is refused
    /// rather than guessed at — the stance `remove` already takes.
    pub(super) fn refuse_multiline_flow(
        &self,
        what: &str,
        path: &str,
        s: usize,
        e: usize,
    ) -> Result<()> {
        if self.source[s..e].contains('\n') {
            return Err(Error::Parse(format!(
                "{what}: the flow collection at `{path}` spans more than one line; only \
                 single-line flow collections accept inserts — reformat it, or splice with \
                 `set`"
            )));
        }
        Ok(())
    }

    /// Render `value` as a single-line flow member: collections in
    /// flow style, scalars with the serializer's quoting (a value the
    /// plain spelling would misread is quoted, line breaks force
    /// double quotes).
    pub(super) fn emit_flow_member(value: &Value) -> Result<String> {
        // A bare string goes through the flow-context speller: the
        // serializer renders a root scalar for block context, where
        // `b, c` is plain-safe — inside `[…]` it is two members.
        if let Value::String(s) = value {
            return Ok(format_string_in_flow(s, SyntaxKind::PlainScalar));
        }
        let cfg = crate::SerializerConfig::new().flow_style(crate::FlowStyle::Flow);
        let rendered = crate::to_string_value_with_config(value, &cfg)?;
        let rendered = rendered.trim_end_matches('\n');
        if rendered.contains('\n') {
            return Err(Error::Parse(
                "cannot spell this value on a single line inside a flow collection".into(),
            ));
        }
        Ok(rendered.to_owned())
    }

    /// Refuse an edit at `pos` when it sits inside a value that is
    /// anchored and aliased elsewhere.
    ///
    /// Such an edit lands at every `*name` site at once, which the
    /// integrity oracle would then report as an unrelated mismatch.
    /// Naming the anchor up front turns a puzzling refusal into an
    /// actionable one — the courtesy `rename_key` already extends.
    pub(super) fn refuse_inside_aliased_anchor(
        &self,
        what: &str,
        path: &str,
        pos: usize,
    ) -> Result<()> {
        if let Some((anchor, alias_count)) = self.aliased_anchor_covering(pos) {
            return Err(Error::Parse(format!(
                "{what}: `{path}` is inside the value anchored by `&{anchor}`, which has \
                 {alias_count} alias reference(s) — inserting here would insert at every \
                 `*{anchor}` site too; call `materialise_aliases_of(\"{anchor}\")` first to \
                 give each site its own copy, then insert"
            )));
        }
        Ok(())
    }

    /// Run `splice`, then hold it to the re-parse and typed-value
    /// guards shared by the sequence insertion mutators, rolling back
    /// to `snapshot` and reporting in `what`'s terms on any failure.
    pub(super) fn guarded_item_splice<F>(
        &mut self,
        splice: F,
        expected: &Value,
        snapshot: &Self,
        what: &str,
    ) -> Result<()>
    where
        F: FnOnce(&mut Self) -> Result<()>,
    {
        if let Err(e) = splice(self) {
            *self = snapshot.clone();
            return Err(Error::Parse(format!(
                "{what} could not be spliced ({e}); the document was left unchanged"
            )));
        }
        if let Err(e) = self.validate() {
            *self = snapshot.clone();
            return Err(Error::Parse(format!(
                "{what} left the document unable to re-parse ({e}); the document was left \
                 unchanged"
            )));
        }
        if *self.as_value() != *expected {
            *self = snapshot.clone();
            return Err(Error::Parse(format!(
                "{what} failed the integrity check — the spliced item did not load back as the \
                 value given (e.g. a layout the emitter could not reproduce at this indent); \
                 the document was left unchanged"
            )));
        }
        Ok(())
    }

    /// Emit `value` for a `- ` sequence-item site whose indicator sits
    /// at `column`, carrying any continuation lines to the item's own
    /// content indent so the splice template's single line grows into
    /// a correctly-indented block.
    pub(super) fn emit_sequence_item<E: Emit + ?Sized>(
        &self,
        value: &E,
        column: usize,
        site: &str,
    ) -> Result<String> {
        let ctx = self.emit_ctx_at(column, site);
        let fragment = value.emit(&ctx)?;
        // `push_back` / `insert_after` splice `{indent}- {fragment}`,
        // so the first line is already placed; every later line must
        // clear the `- ` indicator itself.
        Ok(indent_continuation_lines(
            &fragment,
            column + 2,
            document_break(&self.source),
        ))
    }

    /// The item the insertion mutators anchor against: the column of
    /// item `index`'s `-` indicator in the block sequence at `path`,
    /// and the byte where that item's value starts.
    pub(super) fn sequence_item_anchor(&self, path: &str, index: usize) -> Result<(usize, usize)> {
        let item_path = item_child_path(path, index);
        let (start, _) = self.span_at(&item_path).ok_or_else(|| {
            Error::Parse(format!(
                "could not locate item {index} of `{path}` to anchor the new item's indentation"
            ))
        })?;
        let column = column_of_preceding_dash(&self.source, start).ok_or_else(|| {
            Error::Parse(format!(
                "only block sequences are supported (no `-` anchor before item {index} of \
                 `{path}`)"
            ))
        })?;
        Ok((column, start))
    }

    /// Where a new sibling entry goes in the block mapping at `path`:
    /// the column of the last addressable entry's key, the end of the
    /// line that entry closes on, and the byte its value starts at.
    /// The first two are the anchor `insert_entry` derives its indent
    /// and splice position from; the third is a probe position that is
    /// definitely *inside* the mapping, for the anchor/alias check.
    pub(super) fn mapping_insert_anchor(&self, path: &str) -> Result<(usize, usize, usize)> {
        self.ensure_cache();
        let cache = self.cache.borrow();
        let (value, span_tree) = cache.as_ref().expect("caller validated the document");
        let segments = parse_query_path(path);
        let (target, target_tree) = if path.is_empty() {
            (value, span_tree)
        } else {
            resolve_tree(value, span_tree, &segments)
                .ok_or_else(|| Error::Parse(format!("path not found: {path}")))?
        };
        let Value::Mapping(m) = target else {
            return Err(Error::Parse(format!(
                "`{path}` is not a mapping, so it has no entry to anchor a new key on"
            )));
        };
        if m.is_empty() {
            return Err(Error::Parse(format!(
                "`{path}` is an empty mapping, so it has no entry to anchor indentation \
                 on — use `set` with a fragment instead"
            )));
        }
        let SpanTree::Mapping { entries, .. } = target_tree else {
            return Err(Error::Parse(format!(
                "`{path}` is not a mapping in the source, so it has no entry to anchor a \
                 new key on"
            )));
        };
        // Search from the back for an entry with bytes of its own, over
        // the *span tree* rather than by composing each key back into a
        // path string and re-parsing it. A key containing `.` or `[` —
        // the `app.kubernetes.io/name` convention — cannot survive that
        // round trip, so a mapping of such keys used to look as if none
        // of its entries had source bytes at all.
        //
        // Entries the typed view gained through a `<<` merge are absent
        // here by construction: this tree is built from the source.
        let anchor = entries
            .iter()
            .rev()
            .find_map(|((key_start, key_end), child_tree)| {
                let (start, end) = span_tree_bounds(child_tree);
                if start == end {
                    // An implicit null (`b:` with no value) owns no value
                    // bytes, but its *key* is a real line at the right
                    // column — and it is the line a new sibling belongs
                    // after. Taking the column from the key directly:
                    // `column_of_key_at` infers a key's column from a
                    // *value* offset, so it would walk past this one.
                    let line_start = start_of_line(&self.source, *key_start);
                    let bom = if line_start == 0 {
                        strip_bom(self.source.as_bytes())
                    } else {
                        0
                    };
                    let column = key_start.saturating_sub(line_start + bom);
                    return Some((column, *key_end, *key_start));
                }
                let (start, end) = trim_value_span(&self.source, start, end);
                let column = column_of_key_at(&self.source, start)?;
                Some((column, end, start))
            });
        let (column, end, start) = anchor.ok_or_else(|| {
            Error::Parse(format!(
                "no entry of the mapping at `{path}` has source bytes of its own to anchor \
                 indentation on — every entry is inherited through a \
                 `{MERGE_KEY_SPELLING}` merge — use `set` with a fragment instead"
            ))
        })?;
        // Two fixes to the same line; they compose rather than compete.
        // `anchor_line_end` settles which line the anchor entry owns, so
        // a sibling lands above a trailing comment (#418).
        // `extend_past_kept_blank_lines` then steps over blank lines a
        // keep-chomped scalar owns, so the sibling does not land inside
        // another entry's value (#429). Order matters: the keep-chomped
        // step takes the line the anchor walk settled on.
        let line_end = anchor_line_end(&self.source, start, end, column);
        Ok((
            column,
            extend_past_kept_blank_lines(&self.source, start, line_end),
            start,
        ))
    }
}
