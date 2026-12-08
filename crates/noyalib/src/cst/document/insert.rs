// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Inserting a mapping entry.

use super::*;

impl Document {
    /// Insert a new `key: fragment` entry into the block mapping at
    /// `mapping_path`. The mapping-side analogue of
    /// [`Document::push_back`].
    ///
    /// Behaves like `set` when the key already exists (the value is
    /// replaced losslessly). When the key is new, a sibling line is
    /// spliced after the last existing entry, with the indent matched
    /// to the last entry's key column so the file stays canonical.
    /// Block mappings only in this phase; flow mappings (`{…}`) and
    /// empty mappings are rejected.
    ///
    /// Only the *fragment* is verbatim YAML. The key is a **name**: a
    /// spelling whose plain form would not re-parse to it (`a: b`,
    /// `[x]`, a leading `- `) is quoted automatically, exactly as
    /// [`Document::rename_key`] documents for its new key, and the
    /// existing-key check reads the mapping's own entries — a key
    /// holding `.` or `[` (`app.io/name`, ubiquitous in Kubernetes
    /// labels) inserts as that literal key rather than resolving
    /// through the path syntax.
    ///
    /// # The fragment cannot reach outside the entry
    ///
    /// After the splice, the document's shape outside `mapping_path`
    /// must be unchanged and the mapping must have gained exactly the
    /// one entry asked for — a fragment or key that smuggles sibling
    /// entries (a line break the splice never intended, `v\rc: 3`) is
    /// refused and the document left untouched, the same oracle
    /// [`Document::set`] and [`Document::push_back`] apply.
    ///
    /// # Errors
    ///
    /// - `mapping_path` does not resolve to a mapping.
    /// - The mapping is empty (no anchor for indentation; use `set`
    ///   with a fragment instead).
    /// - `key` is `<<` (the loader reads any `<<` key as a merge
    ///   directive, whatever its quote style) or carries a
    ///   non-printable character.
    /// - `key` already exists but contains `.` or `[`, which the path
    ///   syntax cannot address to replace its value — `remove` the
    ///   entry and insert it afresh, or splice it with `set`.
    /// - The fragment added or removed entries beyond the one asked
    ///   for (the integrity oracle above); the document is left
    ///   unchanged.
    /// - The same parse-after-edit errors as
    ///   [`Document::replace_span`].
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document(
    ///     "metadata:\n  labels:\n    app: noyalib\n",
    /// ).unwrap();
    /// doc.insert_entry("metadata.labels", "env", "prod").unwrap();
    /// let out = doc.to_string();
    /// assert!(out.contains("app: noyalib"));
    /// assert!(out.contains("env: prod"));
    /// ```
    pub fn insert_entry(&mut self, mapping_path: &str, key: &str, fragment: &str) -> Result<()> {
        // The key half is a *name*, not YAML. `rename_key` and
        // `insert_entry_value` already refuse the spellings no quote
        // style can carry; the verbatim tier held the last hole — a
        // key holding a line break spliced sibling entries the caller
        // never asked for.
        if key == MERGE_KEY_SPELLING {
            return Err(Error::Parse(format!(
                "insert_entry: `{MERGE_KEY_SPELLING}` cannot be used as a key name — the loader \
                 treats any `{MERGE_KEY_SPELLING}` key as a merge directive whatever its quote \
                 style, so the entry would not round-trip as a key"
            )));
        }
        if let Some(bad) = first_non_printable(key) {
            return Err(Error::Parse(format!(
                "insert_entry: the key contains the non-printable character U+{:04X}, which is \
                 outside YAML's printable character set — mapping keys may not carry control \
                 characters (tab excepted)",
                bad as u32
            )));
        }

        // Existing-key upsert, decided on the mapping's own entries
        // and addressed through `push_key`, which quotes a key holding
        // `.`, `[`, `]`, or `*` (`app.io/name`, ubiquitous in Kubernetes
        // labels) so the composed path resolves to that entry and never
        // to whatever *nested* entry a plain `"{path}.{key}"` happened
        // to name.
        let child_path = child_path_of(mapping_path, key);
        self.ensure_cache();
        let in_mapping = {
            let cache = self.cache.borrow();
            let (doc_value, _) = cache.as_ref().expect("ensure_cache populated");
            let target = if mapping_path.is_empty() {
                Some(doc_value)
            } else {
                path_value(doc_value, mapping_path)
            };
            matches!(target, Some(Value::Mapping(m)) if m.get(key).is_some())
        };
        // A key token of its own means the entry is here (an implicit
        // null included); a key present in the typed view *without*
        // one is inherited through a `<<` merge, and the insert
        // appends an explicit override instead.
        if in_mapping && self.key_span(&child_path).is_some() {
            return self.set(&child_path, fragment);
        }

        let p = mapping_path.to_owned();
        let k = key.to_owned();
        let f = fragment.to_owned();
        self.guarded_insert(
            mapping_path,
            "insert_entry",
            InsertGrowth::MapEntry(key),
            move |d| d.insert_entry_splice(&p, &k, &f),
        )
    }

    /// The new-key splice for [`Document::insert_entry`]: a sibling
    /// line after the mapping's last entry. Runs under
    /// [`Document::guarded_insert`].
    pub(super) fn insert_entry_splice(
        &mut self,
        mapping_path: &str,
        key: &str,
        fragment: &str,
    ) -> Result<()> {
        // The anchor comes from `mapping_insert_anchor`, which reads
        // the target mapping's own entries out of the span tree; this
        // used to take the last key from the typed view and compose it
        // back into a path string, which no key holding a `.` or `[`
        // survives.
        self.ensure_cache();
        let (key_col, line_end, _) = self.mapping_insert_anchor(mapping_path)?;
        let indent: String = " ".repeat(key_col);
        // The key adopts the site's spelling, quoted when its plain
        // form would not re-parse to the name given — the same
        // courtesy `rename_key` documents for its new key.
        let ctx = self.emit_ctx_at(key_col, mapping_path);
        let key = emit_key(key, &ctx);

        // Single-line values (scalars, flow collections, anything
        // without an interior newline) splice inline. Multi-line
        // fragments — typically the YAML emission of a nested block
        // mapping or sequence — splice as `{key}:\n{children}` with
        // the children re-indented by `key_col + indent_unit` so the
        // nested structure lines up with the surrounding file's
        // convention (Phase 2.2).
        // The fragment is a caller-supplied or generated emission and is
        // always `\n`-separated; only the breaks this splice *adds* take
        // the document's spelling.
        let nl = document_break(&self.source);
        let new_line = if fragment.contains('\n') {
            let unit = detect_indent_unit(&self.source);
            let inner_indent: String = " ".repeat(key_col + unit);
            // Strip leading blank lines so a caller that prefixed `\n`
            // to force block form (see `Entry::insert_value` for a
            // single-entry collection) does not introduce a stray
            // blank between the key and its first child.
            let body = fragment.trim_start_matches('\n');
            let mut buf = format!("{indent}{key}:{nl}");
            for line in body.split('\n') {
                if line.is_empty() {
                    buf.push_str(nl);
                } else {
                    buf.push_str(&inner_indent);
                    buf.push_str(line);
                    buf.push_str(nl);
                }
            }
            buf
        } else {
            format!("{indent}{key}: {fragment}{nl}")
        };
        let lead = leading_break_for_splice(&self.source, line_end);
        self.replace_span(line_end, line_end, &format!("{lead}{new_line}"))
    }

    /// Insert a new sequence item immediately after the item at
    /// `item_path` (e.g. `"items[1]"`).
    ///
    /// `fragment` is the YAML representation of the value; the
    /// `- ` indicator and indentation are derived from the item at
    /// `item_path`.
    ///
    /// # Errors
    ///
    /// - `item_path` does not end in an index.
    /// - The path does not resolve to a sequence item in a block
    ///   sequence.
    /// - The fragment changed the document beyond the single item
    ///   asked for — the same containment oracle
    ///   [`Document::push_back`] documents; the document is left
    ///   unchanged.
    /// - The same parse-after-edit errors as
    ///   [`Document::replace_span`].
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("items:\n  - one\n  - three\n").unwrap();
    /// doc.insert_after("items[0]", "two").unwrap();
    /// assert_eq!(
    ///     doc.to_string(),
    ///     "items:\n  - one\n  - two\n  - three\n",
    /// );
    /// ```
    pub fn insert_after(&mut self, item_path: &str, fragment: &str) -> Result<()> {
        // The container is the parent sequence: `items[2]` -> `items`.
        let container = item_path
            .rfind('[')
            .map_or_else(|| item_path.to_owned(), |b| item_path[..b].to_owned());
        let p = item_path.to_owned();
        let f = fragment.to_owned();
        self.guarded_insert(
            &container,
            "insert_after",
            InsertGrowth::SeqPlusOne,
            move |d| d.insert_after_inner(&p, &f),
        )
    }

    pub(super) fn insert_after_inner(&mut self, item_path: &str, fragment: &str) -> Result<()> {
        let segments = parse_query_path(item_path);
        if !matches!(segments.last(), Some(QuerySegment::Index(_))) {
            return Err(Error::Parse(
                "insert_after: path must end with a sequence index, e.g. `items[2]`".into(),
            ));
        }
        let (item_start, item_end) = self
            .span_at(item_path)
            .ok_or_else(|| Error::Parse(format!("path not found: {item_path}")))?;
        let dash_col = column_of_preceding_dash(&self.source, item_start).ok_or_else(|| {
            Error::Parse(
                "insert_after: only block sequences are supported (no `-` anchor before item)"
                    .into(),
            )
        })?;
        let line_end = end_of_line(&self.source, item_end);
        let indent: String = " ".repeat(dash_col);
        let lead = leading_break_for_splice(&self.source, line_end);
        let nl = document_break(&self.source);
        let new_line = format!("{lead}{indent}- {fragment}{nl}");
        self.replace_span(line_end, line_end, &new_line)
    }

    // ── Auto-formatting insertion (the `Emit` tier) ─────────────────

    /// The emission context for a site starting at `column`: the
    /// conventions of the collection being edited, so an insertion looks
    /// like the lines beside it.
    ///
    /// `site` is the path of the collection receiving the entry.
    /// When it holds scalars they decide the quote style — **plain ones
    /// included**. Only when the site offers no evidence at all (an empty
    /// collection) does this fall back to the document-wide vote.
    ///
    /// The document-wide vote is deliberately unchanged. It counts quoted
    /// scalars against each other and ignores plain ones, so one quoted
    /// line anywhere decided the spelling of every later insertion: on a
    /// Kubernetes manifest, `value: "30"` in a container's env block
    /// dictated the spelling of a label four lines from the top (#290).
    /// `EmitCtx`'s own doc says an implementation should "match the file
    /// it is landing in" — landing in is a *site*, and the whole document
    /// was the wrong radius rather than the wrong idea.
    ///
    /// `Document::dominant_quote_style` is public with documented
    /// behaviour and three doctests pinning it, so its meaning stays as
    /// it is; this narrows what *insertion* asks, not what the function
    /// answers.
    pub(super) fn emit_ctx_at(&self, column: usize, site: &str) -> EmitCtx {
        EmitCtx::new(
            self.quote_style_for_site(site),
            self.dominant_flow_style(),
            self.indent_unit(),
            column,
        )
    }

    /// Quote style for an insertion landing in the collection at `path`,
    /// falling back to the document when that collection has no scalar
    /// values to learn from.
    ///
    /// Reads the collection's entry **values** from the span tree rather
    /// than counting scalar tokens in a byte range. A byte range cannot
    /// tell a key from a value, and mapping keys are almost always plain
    /// — so `a: "one"` / `b: "two"` counts two plain keys against two
    /// quoted values and ties to plain, which is the opposite of what the
    /// site says. Values are the only scalars an insertion imitates.
    pub(super) fn quote_style_for_site(&self, path: &str) -> crate::ScalarStyle {
        let counts = {
            let cache = self.cache.borrow();
            cache.as_ref().and_then(|(value, tree)| {
                let (_, sub) = resolve_tree(value, tree, &parse_query_path(path))?;
                let mut counts = (0_usize, 0_usize, 0_usize);
                let mut tally = |t: &SpanTree| {
                    // Only leaves are scalars; a nested collection has no
                    // spelling of its own to copy.
                    if let SpanTree::Leaf(start, _) = t {
                        match self.source.as_bytes().get(*start) {
                            Some(b'"') => counts.2 += 1,
                            Some(b'\'') => counts.1 += 1,
                            Some(_) => counts.0 += 1,
                            None => {}
                        }
                    }
                };
                match sub {
                    SpanTree::Mapping { entries, .. } => {
                        for (_, v) in entries {
                            tally(v);
                        }
                    }
                    SpanTree::Sequence { items, .. } => {
                        for item in items {
                            tally(item);
                        }
                    }
                    _ => return None,
                }
                Some(counts)
            })
        };
        match counts {
            Some((plain, single, double)) if plain + single + double > 0 => {
                // Plain needs a *strict* majority. A tie means the site is
                // genuinely mixed — `a: 1` beside `b: 'two'` — and there
                // the existing quoting is the better guide than a
                // preference for bare scalars. #290 is about unrelated
                // lines deciding the spelling, not about mixed sites, and
                // every case it reports has plain winning outright.
                if plain > single && plain > double {
                    crate::ScalarStyle::Plain
                } else if single >= double {
                    crate::ScalarStyle::SingleQuoted
                } else {
                    crate::ScalarStyle::DoubleQuoted
                }
            }
            _ => self.dominant_quote_style(),
        }
    }
}
