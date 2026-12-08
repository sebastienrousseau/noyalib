// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Inserting a mapping entry from a typed value.

use super::*;

impl Document {
    /// Insert `key: value` into the block mapping at `mapping_path`,
    /// formatting **both** halves so they re-parse to exactly the key
    /// and value given.
    ///
    /// The typed counterpart of [`Document::insert_entry`], which
    /// splices its `&str` arguments verbatim: `insert_entry(m, "k",
    /// "a: b")` grows a nested mapping, where
    /// `insert_entry_value(m, "k", "a: b")` inserts the *string*
    /// `"a: b"`. Quoting follows the file's dominant scalar style
    /// except where that style would misrepresent the data, in which
    /// case quoting is forced (see [`Emit`]).
    ///
    /// When `key` already exists its value is replaced in place;
    /// otherwise a sibling line is appended after the mapping's last
    /// entry, indented to match.
    ///
    /// After the splice the document must re-parse **and** its typed
    /// value must equal the pre-edit value with exactly this one entry
    /// set, or the edit is rolled back — the guard the verbatim path
    /// cannot offer, since a fragment that restructures the document
    /// is still valid YAML.
    ///
    /// An existing key is an **upsert**: its value is rewritten in place,
    /// including when that value is an implicit null (`a:`), which is an entry
    /// the mapping already has rather than one to append. A key it only
    /// *inherits* through a `<<` merge has no entry here at all, so an
    /// explicit one is created to override it.
    ///
    /// A new key into a **flow** mapping — `{a: 1}`, `{}`, or a whole
    /// document spelled as one — splices `, key: value` before the
    /// closing brace (#338); only single-line flow mappings accept
    /// inserts.
    ///
    /// # Errors
    ///
    /// - `mapping_path` does not resolve to a mapping, or an empty
    ///   **block**-context mapping leaves no entry to anchor
    ///   indentation on (use [`Document::set`] with a fragment).
    /// - The flow mapping at `mapping_path` spans more than one line.
    /// - `key` is `<<` (the loader reads any `<<` key as a merge
    ///   directive, whatever its quote style) or carries a
    ///   non-printable character.
    /// - The value has no auto-formatted spelling (see [`Emit::emit`]).
    /// - The splice would not re-parse, or fails the integrity check
    ///   above; the document is left unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("labels:\n  app: noyalib\n").unwrap();
    /// doc.insert_entry_value("labels", "version", "8080").unwrap();
    /// // Quoted: the plain spelling would load as a number.
    /// assert_eq!(
    ///     doc.to_string(),
    ///     "labels:\n  app: noyalib\n  version: \"8080\"\n",
    /// );
    /// ```
    pub fn insert_entry_value<E: Emit + ?Sized>(
        &mut self,
        mapping_path: &str,
        key: &str,
        value: &E,
    ) -> Result<()> {
        self.check_insert_entry_key(mapping_path, key)?;

        let expected_child = value.expected_value()?;
        let expected = {
            let cache = self.cache.borrow();
            let (doc_value, _) = cache.as_ref().expect("validate populated the cache");
            expected_after_insert_entry(doc_value, mapping_path, key, &expected_child)?
        };
        let child_path = child_path_of(mapping_path, key);
        let existing = self.existing_entry_span(mapping_path, key, &child_path);
        let is_collection = matches!(expected_child, Value::Sequence(_) | Value::Mapping(_));
        if existing.is_some() && is_collection {
            return Err(Error::Parse(format!(
                "insert_entry_value: `{key}` already exists in `{mapping_path}` and its value \
                 is being replaced with a collection — growing a scalar entry into a nested \
                 block is not an in-place edit; `remove` the entry first, or splice the \
                 layout you want with `set`"
            )));
        }

        // A new key into a **flow** mapping — `{a: 1}`, `{}`, or the
        // whole document being one — splices `, key: value` before the
        // closing brace instead of appending a line (#338). Upserts of
        // an existing key fall through: `set` already writes into flow
        // sites.
        if existing.is_none()
            && let Some(span) = self.flow_collection_span(mapping_path, b'{')
        {
            return self.insert_flow_entry(mapping_path, key, &expected_child, &expected, span);
        }
        let (column, anchor_pos, probe) = self.entry_insert_anchor(existing, mapping_path, key)?;
        self.refuse_inside_aliased_anchor("insert_entry_value", mapping_path, probe)?;
        // Learn the spelling from the mapping being edited, not the whole
        // document (#290).
        let ctx = self.emit_ctx_at(column, mapping_path);
        let fragment = value.emit(&ctx)?;
        let key_spelling = emit_key(key, &ctx);
        let snapshot = self.clone();
        let spliced = if existing.is_some() {
            // Replace in place. The fragment's continuation lines (a
            // block scalar's body) shift to the existing key's column,
            // landing at `key_col + 2` — the depth `set_value` writes.
            let inline = indent_continuation_lines(&fragment, column, document_break(&self.source));
            self.set(&child_path, &inline)
        } else {
            self.splice_new_entry(anchor_pos, column, &key_spelling, &fragment, is_collection)
        };
        self.finish_entry_insert(spliced, snapshot, &expected, key, mapping_path)
    }

    /// Refuse an `insert_entry_value` whose document does not parse or
    /// whose key cannot round-trip as a key.
    pub(super) fn check_insert_entry_key(&mut self, mapping_path: &str, key: &str) -> Result<()> {
        if let Err(e) = self.validate() {
            return Err(Error::Parse(format!(
                "insert_entry_value: the document does not parse, so `{mapping_path}` cannot \
                 be resolved ({e}); the document was left unchanged"
            )));
        }
        if key == MERGE_KEY_SPELLING {
            return Err(Error::Parse(format!(
                "insert_entry_value: `{MERGE_KEY_SPELLING}` cannot be used as a key name — the \
                 loader treats any `{MERGE_KEY_SPELLING}` key as a merge directive whatever its \
                 quote style, so the entry would not round-trip as a key"
            )));
        }
        if let Some(bad) = first_non_printable(key) {
            return Err(Error::Parse(format!(
                "insert_entry_value: the key contains the non-printable character U+{:04X}, \
                 which is outside YAML's printable character set — mapping keys may not carry \
                 control characters (tab excepted)",
                bad as u32
            )));
        }
        Ok(())
    }

    /// The span `insert_entry_value` rewrites when `key` is already an
    /// entry of the mapping at `mapping_path`.
    pub(super) fn existing_entry_span(
        &self,
        mapping_path: &str,
        key: &str,
        child_path: &str,
    ) -> Option<(usize, usize)> {
        // Does the mapping already carry this key?
        let in_mapping = {
            let cache = self.cache.borrow();
            let (doc_value, _) = cache.as_ref().expect("validate populated the cache");
            let target = if mapping_path.is_empty() {
                Some(doc_value)
            } else {
                path_value(doc_value, mapping_path)
            };
            matches!(target, Some(Value::Mapping(m)) if m.get(key).is_some())
        };
        // A key present in the typed view but with no *value* span used to be
        // read as inherited through a `<<` merge — nothing to replace, so an
        // explicit entry overrides it. Since #165 that no longer identifies a
        // merge on its own: an implicit null (`a:`) has no value span either,
        // and appending there produced a second `a` key at `Ok`. The key token
        // separates them. A merged-in key has none, because it is not in this
        // mapping's source at all; an implicit null has one, so the entry is
        // already here and `set` writes into it. The path is spelled by
        // `push_key`, so a key holding `.`, `[`, `]`, or `*` addresses
        // itself.
        if in_mapping {
            self.span_at(child_path).or_else(|| {
                self.key_span(child_path)
                    .and_then(|_| self.write_span(child_path).ok())
            })
        } else {
            None
        }
    }

    /// Splice `key: value` into the single-line flow mapping spanning
    /// `fs..fe` at `mapping_path`.
    pub(super) fn insert_flow_entry(
        &mut self,
        mapping_path: &str,
        key: &str,
        expected_child: &Value,
        expected: &Value,
        (fs, fe): (usize, usize),
    ) -> Result<()> {
        self.refuse_multiline_flow("insert_entry_value", mapping_path, fs, fe)?;
        self.refuse_inside_aliased_anchor("insert_entry_value", mapping_path, fs)?;
        let ctx = self.emit_ctx_at(0, mapping_path);
        let key_spelling = emit_key(key, &ctx);
        let rendered = Self::emit_flow_member(expected_child)?;
        let body_is_empty = is_yaml_blank(&self.source[fs + 1..fe - 1]);
        let member = if body_is_empty {
            format!("{key_spelling}: {rendered}")
        } else {
            format!(", {key_spelling}: {rendered}")
        };
        let snapshot = self.clone();
        self.guarded_item_splice(
            |doc| doc.replace_span(fe - 1, fe - 1, &member),
            expected,
            &snapshot,
            &format!("insert_entry_value: inserting `{key}` into `{mapping_path}`"),
        )
    }

    /// The insertion point for [`Self::insert_entry_value`]:
    /// `(column, anchor_pos, probe)`.
    pub(super) fn entry_insert_anchor(
        &self,
        existing: Option<(usize, usize)>,
        mapping_path: &str,
        key: &str,
    ) -> Result<(usize, usize, usize)> {
        // The column the emission indents against, and the byte
        // position the edit touches: an existing key keeps its own
        // column and is rewritten at its value span, a new one takes
        // the last addressable sibling's column and is spliced at the
        // end of that sibling's line.
        match existing {
            Some((start, _)) => Ok((
                column_of_key_at(&self.source, start).ok_or_else(|| {
                    Error::Parse(format!(
                        "insert_entry_value: could not locate the column of the existing key \
                         `{key}` in `{mapping_path}`"
                    ))
                })?,
                start,
                start,
            )),
            None => self.mapping_insert_anchor(mapping_path),
        }
    }

    /// Splice a new block entry `key_spelling` at `anchor_pos`, indented
    /// to `column`: `key:` with the emission as its children for a
    /// collection, `key: value` otherwise.
    pub(super) fn splice_new_entry(
        &mut self,
        anchor_pos: usize,
        column: usize,
        key_spelling: &str,
        fragment: &str,
        is_collection: bool,
    ) -> Result<()> {
        let indent = " ".repeat(column);
        if is_collection {
            // `key:` then the emission as its children, one indent
            // step in from the key.
            let inner = " ".repeat(column + self.indent_unit());
            let lead = leading_break_for_splice(&self.source, anchor_pos);
            let nl = document_break(&self.source);
            let mut line = format!("{lead}{indent}{key_spelling}:{nl}");
            for body_line in fragment.split('\n') {
                if body_line.is_empty() {
                    line.push_str(nl);
                } else {
                    line.push_str(&inner);
                    line.push_str(body_line);
                    line.push_str(nl);
                }
            }
            self.replace_span(anchor_pos, anchor_pos, &line)
        } else {
            let nl = document_break(&self.source);
            let inline = indent_continuation_lines(fragment, column, nl);
            let lead = leading_break_for_splice(&self.source, anchor_pos);
            let line = format!("{lead}{indent}{key_spelling}: {inline}{nl}");
            self.replace_span(anchor_pos, anchor_pos, &line)
        }
    }

    /// Hold an `insert_entry_value` splice to the re-parse and typed
    /// oracle guards, rolling back to `snapshot` on any failure.
    pub(super) fn finish_entry_insert(
        &mut self,
        spliced: Result<()>,
        snapshot: Self,
        expected: &Value,
        key: &str,
        mapping_path: &str,
    ) -> Result<()> {
        if let Err(e) = spliced {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "insert_entry_value: inserting `{key}` into `{mapping_path}` could not be \
                 spliced ({e}); the document was left unchanged"
            )));
        }
        if let Err(e) = self.validate() {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "insert_entry_value: inserting `{key}` into `{mapping_path}` left the document \
                 unable to re-parse ({e}); the document was left unchanged"
            )));
        }
        if oracle_rejects(&self.as_value(), expected) {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "insert_entry_value: inserting `{key}` into `{mapping_path}` failed the \
                 integrity check — the spliced entry did not load back as the value given \
                 (e.g. a key the mapping already inherits through a `{MERGE_KEY_SPELLING}` \
                 merge, or a layout the emitter could not reproduce at this indent); the \
                 document was left unchanged"
            )));
        }
        Ok(())
    }
}
