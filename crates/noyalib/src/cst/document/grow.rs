// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Growing a scalar into a collection and parent-creating writes.

use super::*;

impl Document {
    /// Grow the scalar at `path` into a collection: the one shape
    /// [`set_value`](Self::set_value) refuses, provided as its own
    /// opt-in route (#328's follow-up). The collection is rendered
    /// block at the document's [`indent_unit`](Self::indent_unit), or
    /// flow when the site sits inside a flow collection, and the
    /// candidate is verified to load back as the document with exactly
    /// this path replaced before a byte changes.
    ///
    /// Placement follows where the scalar sits:
    ///
    /// - **On its mapping key's line** (`tags: solo`): a block
    ///   collection cannot start there, so it moves onto its own
    ///   lines, one indent step past the key; a comment trailing the
    ///   scalar stays on the key's line. An implicit null (`tags:`)
    ///   takes the same placement.
    /// - **On its own line, or a sequence item's** (`k:` / `  solo`,
    ///   `- solo`): the collection takes the scalar's place at the
    ///   scalar's own column; a block collection may begin on a `- `
    ///   line. A trailing comment stays above the collection, or on
    ///   the sequence indicator line.
    /// - **Inside a flow collection**: rendered flow, in place.
    ///
    /// A collection already at `path` is #328's own case and is
    /// delegated to it, so a caller writing collections can use this
    /// method alone; a value **equal** to the current one is a no-op
    /// that leaves the bytes untouched.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    /// use noyalib::{Value, from_str};
    ///
    /// let mut doc = parse_document("tags: solo\nname: x\n").unwrap();
    /// let tags: Value = from_str("[a, b]").unwrap();
    /// doc.grow_value("tags", &tags).unwrap();
    /// assert_eq!(doc.to_string(), "tags:\n  - a\n  - b\nname: x\n");
    /// ```
    ///
    /// # Errors
    ///
    /// - The value is a scalar: writing one is
    ///   [`set_value`](Self::set_value)'s job.
    /// - Path not found.
    /// - The entry's value is a `*name` alias token: a collection
    ///   grown in a reference's place is not an in-place edit.
    /// - The target sits inside an anchored value with live alias
    ///   references (#338).
    /// - The scalar carries a `&anchor` / `!tag` property, which the
    ///   collection would drop.
    /// - The scalar's source layout is not one of the shapes above.
    /// - The spliced candidate does not re-parse, or does not load
    ///   back as the value given; the source is left byte-identical.
    pub fn grow_value(&mut self, path: &str, value: &Value) -> Result<()> {
        if !matches!(value, Value::Sequence(_) | Value::Mapping(_)) {
            return Err(Error::Parse(
                "grow_value writes a collection; use `set_value` for a scalar value".into(),
            ));
        }
        let ((s, e), alias_target) = self.write_span_resolved(path)?;
        refuse_collection_over_alias_token(path, alias_target)?;
        let segments = parse_query_path(path);
        let (expected, current_is_collection) = {
            self.ensure_cache();
            let cache = self.cache.borrow();
            let (root, _) = cache.as_ref().expect("ensure_cache populated");
            let current = typed_value_at(root, &segments);
            if current == Some(value) {
                return Ok(());
            }
            let is_collection = matches!(current, Some(Value::Sequence(_) | Value::Mapping(_)));
            let mut expected = root.clone();
            match path_value_mut(&mut expected, &segments) {
                Some(slot) => *slot = value.clone(),
                None => return Err(Error::Parse(format!("path not found: {path}"))),
            }
            (expected, is_collection)
        };
        if current_is_collection {
            return self.replace_collection_value(path, value, s, e);
        }
        self.grow_scalar_value(path, value, &expected, s, e)
    }

    /// Render a scalar's replacement after checking its source ownership.
    pub(super) fn grow_scalar_value(
        &mut self,
        path: &str,
        value: &Value,
        expected: &Value,
        s: usize,
        e: usize,
    ) -> Result<()> {
        self.refuse_inside_aliased_anchor("grow_value", path, s)?;
        if matches!(self.source.as_bytes().get(s), Some(b'&' | b'!')) {
            return Err(Error::Parse(format!(
                "grow_value cannot replace the scalar at `{path}`: it carries an anchor \
                 or tag property, which the collection written in its place would drop"
            )));
        }
        let (s, e, fragment) = if in_flow_collection(&self.green, s) {
            (s, e, self.render_flow_collection(value)?)
        } else {
            self.growing_block_fragment(path, value, s, e)?
        };
        self.collection_oracle_splice("grow_value", path, expected, s, e, &fragment)
    }

    /// Place a growing block collection and retain the scalar's comment.
    pub(super) fn growing_block_fragment(
        &self,
        path: &str,
        value: &Value,
        s: usize,
        e: usize,
    ) -> Result<(usize, usize, String)> {
        // A replaced scalar no longer owns its keep-chomped breaks. Leave
        // them outside the splice so the next key remains on its own line.
        let (_, e) = trim_trailing_blank(&self.source, s, e);
        let line_start = self.source[..s].rfind(['\r', '\n']).map_or(0, |i| i + 1);
        let lead = self.source[line_start..s].trim_end_matches([' ', '\t']);
        let on_key_line = lead.ends_with(':');
        let (start, column) = if on_key_line {
            (
                line_start + lead.len(),
                key_column(&self.source, line_start) + self.indent_unit(),
            )
        } else if lead.is_empty() || (lead.ends_with('-') && s != e) {
            (s, s - line_start)
        } else {
            return Err(Error::Parse(format!(
                "grow_value cannot replace the scalar at `{path}`: its source layout \
                 is not supported"
            )));
        };
        let rendered = self.render_block_collection(value, column)?;
        let comment_span = growth_comment_span(&self.source, s, e);
        let end = comment_span.map_or(e, |(_, ce)| e.max(ce));
        let comment = comment_span.map(|(cs, ce)| &self.source[cs..ce]);
        let pad = " ".repeat(column);
        let fragment = match (on_key_line, comment) {
            (true, Some(comment)) => format!(" {comment}\n{pad}{rendered}"),
            (true, None) => format!("\n{pad}{rendered}"),
            (false, Some(comment)) => format!("{comment}\n{pad}{rendered}"),
            (false, None) => rendered,
        };
        Ok((start, end, fragment))
    }

    /// Set or create the entry addressed by a prevalidated [`QueryPath`].
    ///
    /// This is the strict-input counterpart to [`set_path`](Self::set_path):
    /// parse untrusted input once, handle [`crate::PathError`] explicitly,
    /// then apply the validated path without ambiguity between malformed and
    /// missing input.
    pub fn set_query_path(&mut self, path: &QueryPath, value: &Value) -> Result<()> {
        self.set_path(&path.to_string(), value)
    }

    /// Like [`set_value`](Self::set_value), but creates every missing
    /// mapping level along `path` on the way (#327, ADR-0009).
    ///
    /// A frontmatter writer setting `menu.visible` must not care
    /// whether `menu:` exists yet — the writer it replaces creates it.
    /// `set_path` resolves the deepest existing ancestor and:
    ///
    /// - **whole path exists** — behaves exactly like
    ///   [`set_value`](Self::set_value) (upsert, equal-value no-op,
    ///   scalar-only replacement);
    /// - **a block-mapping ancestor exists** — inserts the remaining
    ///   chain through
    ///   [`insert_entry_value`](Self::insert_entry_value), which owns
    ///   the indentation, quoting, and the typed-oracle guard;
    /// - **the document is empty** (nothing but comments, blank lines,
    ///   or a bare `---`) — appends the rendered chain after the
    ///   existing bytes, so a comment header survives its document's
    ///   first key.
    ///
    /// The style machinery is the same one every `*_value` mutator
    /// uses: quoting stays with [`Emit`], new levels indent at the
    /// document's [`indent_unit`](Self::indent_unit), and the edit is
    /// verified to change exactly the addressed path before it is
    /// kept.
    ///
    /// # Errors
    ///
    /// - An existing path segment resolves to a scalar (`title.x`
    ///   where `title` is a string) or to a null value other than the
    ///   empty document root; the source is left byte-identical.
    /// - A missing segment is a sequence index — `set_path` creates
    ///   mappings, never sequence items.
    /// - The nearest existing ancestor is a flow collection or an
    ///   empty `{}` — the flow inserters are tracked by #338; the
    ///   refusal is clean.
    /// - The same errors as [`set_value`](Self::set_value) /
    ///   [`insert_entry_value`](Self::insert_entry_value) otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    /// use noyalib::Value;
    ///
    /// // Creates the missing `menu:` level.
    /// let mut doc = parse_document("title: x\n").unwrap();
    /// doc.set_path("menu.visible", &Value::Bool(true)).unwrap();
    /// assert_eq!(doc.to_string(), "title: x\nmenu:\n  visible: true\n");
    ///
    /// // An empty document receives its first key.
    /// let mut doc = parse_document("").unwrap();
    /// doc.set_path("menu.visible", &Value::Bool(true)).unwrap();
    /// assert_eq!(doc.to_string(), "menu:\n  visible: true\n");
    ///
    /// // An existing leaf is an ordinary upsert.
    /// let mut doc = parse_document("menu:\n  visible: false\n").unwrap();
    /// doc.set_path("menu.visible", &Value::Bool(true)).unwrap();
    /// assert_eq!(doc.to_string(), "menu:\n  visible: true\n");
    /// ```
    pub fn set_path(&mut self, path: &str, value: &Value) -> Result<()> {
        if let Err(e) = self.validate() {
            return Err(Error::Parse(format!(
                "set_path: the document does not parse, so `{path}` cannot be resolved \
                 ({e}); the document was left unchanged"
            )));
        }
        let segments = parse_query_path(path);
        if segments.is_empty() {
            return Err(Error::Parse(
                "set_path requires a non-empty path (the document root is not an entry)".into(),
            ));
        }
        self.ensure_cache();
        let missing_from = {
            let cache = self.cache.borrow();
            let (root, _) = cache.as_ref().expect("ensure_cache populated");
            first_missing_segment(root, &segments, path)?
        };
        if missing_from == segments.len() {
            return self.set_value(path, value);
        }
        // Everything still to create must be a mapping key: a sequence
        // has no natural "missing item" to materialise.
        for segment in &segments[missing_from..] {
            match segment {
                QuerySegment::Key(_) => {}
                QuerySegment::Index(i) => {
                    return Err(Error::Parse(format!(
                        "set_path: `{path}` needs sequence item [{i}] created, and set_path \
                         creates mappings only — push the item with `push_back_value` first"
                    )));
                }
                QuerySegment::Wildcard | QuerySegment::RecursiveDescent => {
                    return Err(Error::Parse(format!(
                        "set_path: `{path}` contains a wildcard or recursive-descent segment, \
                         which does not address a single entry"
                    )));
                }
            }
        }
        // Wrap the value in one mapping per missing level below the
        // first, innermost out: `menu.theme.dark` over an existing root
        // becomes insert(root, "menu", {theme: {dark: value}}).
        let mut nested = value.clone();
        for segment in segments[missing_from + 1..].iter().rev() {
            let QuerySegment::Key(key) = segment else {
                unreachable!("non-key segments rejected above")
            };
            let mut level = Mapping::new();
            let _ = level.insert(key.clone(), nested);
            nested = Value::Mapping(level);
        }
        let QuerySegment::Key(first_missing) = &segments[missing_from] else {
            unreachable!("non-key segments rejected above")
        };

        let root_is_null = {
            let cache = self.cache.borrow();
            let (root, _) = cache.as_ref().expect("ensure_cache populated");
            matches!(root, Value::Null)
        };
        if missing_from == 0 && root_is_null {
            return self.append_first_entry(path, first_missing, nested);
        }
        let ancestor_path = format_query_prefix(&segments[..missing_from]);
        self.insert_entry_value(&ancestor_path, first_missing, &nested)
    }

    /// The empty-document arm of [`set_path`](Self::set_path): render
    /// the whole new chain and append it after the existing bytes
    /// (comments, blank lines, a bare `---`), so nothing an author
    /// wrote is disturbed. The candidate is parsed and compared to the
    /// expected typed value *before* the document is touched — a null
    /// the author spelled out (`null`, `~`) fails that check and is
    /// refused with the source byte-identical.
    pub(super) fn append_first_entry(
        &mut self,
        path: &str,
        key: &str,
        nested: Value,
    ) -> Result<()> {
        let mut expected_root = Mapping::new();
        let _ = expected_root.insert(key.to_owned(), nested);
        let expected = Value::Mapping(expected_root);
        let config = crate::SerializerConfig::new().indent(self.indent_unit());
        let mut rendered = crate::to_string_value_with_config(&expected, &config)?;
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }
        let needs_break = !self.source.is_empty() && !self.source.ends_with('\n');
        let fragment = if needs_break {
            format!("\n{rendered}")
        } else {
            rendered
        };
        let mut candidate = String::with_capacity(self.source.len() + fragment.len());
        candidate.push_str(&self.source);
        candidate.push_str(&fragment);
        let candidate_value: Value =
            crate::parser::parse_exactly_one_value(&candidate, &self.config).map_err(|e| {
                Error::Parse(format!(
                    "set_path: `{path}` cannot be created here — the document's root is not a \
                     mapping and not empty ({e}); the document was left unchanged"
                ))
            })?;
        if oracle_rejects(&candidate_value, &expected) {
            return Err(Error::Parse(format!(
                "set_path: `{path}` cannot be created here — the document's root already \
                 holds a non-mapping value; the document was left unchanged"
            )));
        }
        let end = self.source.len();
        self.replace_span(end, end, &fragment)
    }
}
