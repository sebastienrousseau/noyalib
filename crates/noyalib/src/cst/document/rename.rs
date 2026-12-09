// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Renaming a mapping key.

use super::*;

impl Document {
    /// Rename the key of the mapping entry at `path` to `new_key`,
    /// leaving every other byte — the `:`, the value, whitespace,
    /// comments, and sibling entries — untouched.
    ///
    /// `path` addresses the entry the same way [`Document::set`] and
    /// [`Document::remove`] address it: the path points at the
    /// entry's *value*; the operation rewrites that entry's *key*
    /// token.
    ///
    /// `new_key`'s spelling is *style-matched to the key it
    /// replaces*: a plain key stays plain when `new_key`'s plain
    /// spelling re-parses to exactly that string, a single-quoted
    /// key stays single-quoted, a double-quoted key stays
    /// double-quoted. Quoting is forced only when the plain
    /// spelling would not re-parse to `new_key` (`a: b`, `-flag`,
    /// `8080`, `true`) — a plain site then falls back to double
    /// quotes.
    ///
    /// Renaming a key to its current spelling is a no-op — `Ok(())`
    /// with no bytes modified. "Current spelling" is decided on the
    /// *decoded* key, so a plain `true:` renamed to `"true"` stays
    /// plain rather than being requoted. The guarantee applies to
    /// every path that resolves to a mapping entry; paths that fail
    /// to resolve at all (alias-addressed content, keys produced by
    /// a `<<` merge) report their resolution error instead.
    ///
    /// After the splice the document must re-parse cleanly **and**
    /// its typed value must equal the old value with exactly that
    /// one key renamed — same entry position, same value. If either
    /// check fails, the document is rolled back to its previous
    /// state and an error is returned.
    ///
    /// Restrictions in this phase:
    /// - Both block-mapping and flow-mapping entries rename (#338);
    ///   in flow context a new key whose plain spelling would read as
    ///   flow structure (`,` `[` `]` `{` `}`) is double-quoted.
    /// - The entry's key must be a simple scalar token (plain,
    ///   single-quoted, or double-quoted). Alias keys (`*name :`)
    ///   are rejected. Explicit complex keys (`? [a, b]`) are not
    ///   addressable by the path syntax in the first place — their
    ///   stringified form contains bracket segments, which the path
    ///   parser reads as sequence indices — so they cannot be
    ///   renamed; the surrounding mapping's other entries rename
    ///   normally.
    ///
    /// # Errors
    ///
    /// - Path not found, or it does not address a mapping entry
    ///   (e.g. it ends in a sequence index).
    /// - `path` contains a bracket segment that is neither a
    ///   non-negative integer nor a quoted key (`servers[web]`) — the
    ///   shared path parser drops such a segment, which would rename
    ///   the *parent* key, so `rename_key` refuses it outright. A key
    ///   the grammar would misread is addressed as `servers["web"]`.
    /// - `new_key` is `<<`: the loader treats a `<<` key as a merge
    ///   directive whatever its quote style, so the rename cannot
    ///   round-trip.
    /// - `new_key` contains a non-printable character (any control
    ///   character other than tab, `U+007F`, or a `U+0080..=U+009F`
    ///   C1 control) — YAML's printable set excludes them and no
    ///   scalar style can spell them here.
    /// - Restrictions above.
    /// - The containing mapping already has a *different* entry
    ///   whose key equals `new_key` — the rename would create a
    ///   duplicate and silently change data. Reported separately
    ///   when that sibling comes from a `<<` merge rather than from
    ///   the mapping's own source entries.
    /// - The addressed key has no entry of its own because a `<<`
    ///   merge key produced it — the key lives in the merged
    ///   mapping, so that is where it must be renamed.
    /// - The path is reached *through* an alias (`*name`): the
    ///   bytes at that site belong to the anchor, so the anchor's
    ///   own entry must be renamed instead.
    /// - The entry lies inside an anchored value that has alias
    ///   references — the rename would propagate to every `*name`
    ///   site. Call [`Document::materialise_aliases_of`] first.
    /// - The re-parse / integrity guard above; the document is left
    ///   unchanged.
    /// - The document no longer parses (an earlier edit left it in
    ///   the optimistically-committed broken state — see
    ///   [`Document::validate`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("name: foo  # the project\nversion: 0.0.1\n").unwrap();
    /// doc.rename_key("name", "title").unwrap();
    /// assert_eq!(doc.to_string(), "title: foo  # the project\nversion: 0.0.1\n");
    /// ```
    ///
    /// A new key that is not plain-safe is quoted automatically:
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("name: foo\n").unwrap();
    /// doc.rename_key("name", "a: b").unwrap();
    /// assert_eq!(doc.to_string(), "\"a: b\": foo\n");
    /// assert_eq!(doc.as_value()["a: b"].as_str(), Some("foo"));
    /// ```
    pub fn rename_key(&mut self, path: &str, new_key: &str) -> Result<()> {
        // An earlier edit may have left the document in the
        // optimistically-committed broken state (see `validate`), in
        // which case `ensure_cache` would panic. Surface it as an
        // error instead — `rename_key` returns `Result` and
        // documents no panics.
        self.validate().map_err(|e| {
            Error::Parse(format!(
                "rename_key: the document does not parse, so `{path}` cannot be resolved \
                 ({e}); the document was left unchanged"
            ))
        })?;
        let segments = parse_rename_path(path)?;

        refuse_unusable_key(new_key)?;
        let Some(target) = self.rename_target(path, &segments, new_key)? else {
            return Ok(());
        };
        let replacement = rename_spelling(new_key, &target);
        if replacement == self.source[target.start..target.end] {
            // Spelling-identical after formatting — nothing to splice.
            return Ok(());
        }
        self.splice_rename(
            path,
            &segments,
            new_key,
            (target.start, target.end),
            &replacement,
        )
    }

    /// The key token `rename_key` will replace, or `None` when the key
    /// already decodes to `new_key`. Every refusal that depends on the
    /// document's structure happens here.
    fn rename_target(
        &self,
        path: &str,
        segments: &[QuerySegment],
        new_key: &str,
    ) -> Result<Option<RenameTarget>> {
        // Resolve the entry's key span via the typed cache — the
        // same resolver family `remove` uses (`entry_line_span`
        // computes this key span and discards its end; here it is
        // the target). The sibling-duplicate refusal happens during
        // resolution, where the containing mapping is at hand.
        let (key_start, key_end) = {
            let cache = self.cache.borrow();
            let (value, span_tree) = cache.as_ref().expect("validate populated the cache");
            entry_key_site(value, span_tree, segments, new_key)?
        };
        if key_start == key_end {
            // The loader records a zero-width key span for keys that
            // are not a single scalar node — in practice alias keys
            // (`*name :`); an explicit complex key (`? [a, b]`) has
            // one too, but its stringified form is not addressable
            // by the path syntax, so it never reaches here.
            return Err(Error::Parse(format!(
                "rename_key: the key at `{path}` is not a simple scalar token \
                 (alias keys cannot be renamed)"
            )));
        }

        // Green-tree guards: the addressed key must be a scalar
        // token that belongs to a *block* mapping entry.
        let (token_kind, (tok_start, tok_end), parent_kind) =
            token_at_with_parent(&self.green, key_start, 0).ok_or_else(|| {
                Error::Parse(format!(
                    "rename_key: could not locate the key token for `{path}`"
                ))
            })?;

        // The scanner captures a plain scalar at end-of-line with
        // its trailing line break (see `anchored_scalar_text`) — an
        // explicit key (`? foo`) ends its line, so keep separator
        // whitespace out of the splice.
        let (tok_start, tok_end) = trim_trailing_blank(&self.source, tok_start, tok_end);

        // No-op check, decided on the *decoded* key rather than on
        // the spelling `format_key_for_site` would produce: a plain
        // `true:` renamed to `"true"` must stay plain, not be
        // requoted into a different YAML type. It runs before the
        // remaining refusals so a same-name rename is `Ok(())`
        // wherever the entry resolves at all — including inside a
        // flow mapping, whose renames are otherwise a follow-up.
        if let Some(current) = decode_key_token(&self.source[tok_start..tok_end], token_kind)
            && current == new_key
        {
            return Ok(None);
        }

        // Both block-mapping entries and flow-mapping entries are
        // renameable (#338): the key token is a scalar span either
        // way, and the splice-then-oracle tail below is style-blind.
        if !matches!(
            parent_kind,
            SyntaxKind::MappingEntry | SyntaxKind::FlowMapping
        ) {
            return Err(Error::Parse(format!(
                "rename_key: `{path}` does not address a mapping entry key"
            )));
        }
        if !matches!(
            token_kind,
            SyntaxKind::PlainScalar
                | SyntaxKind::SingleQuotedScalar
                | SyntaxKind::DoubleQuotedScalar
        ) {
            return Err(Error::Parse(format!(
                "rename_key: the key at `{path}` is not a simple scalar token \
                 (alias keys cannot be renamed)"
            )));
        }

        // An entry inside an anchored value is shared with every
        // `*name` site: renaming the key here renames it at all of
        // them, which the integrity oracle would reject as an
        // unrelated "duplicate key". Diagnose the real cause first.
        if let Some((anchor, alias_count)) = self.aliased_anchor_covering(tok_start) {
            return Err(Error::Parse(format!(
                "rename_key: `{path}` is inside the value anchored by `&{anchor}`, which has \
                 {alias_count} alias reference(s) — renaming the key here would rename it at \
                 every `*{anchor}` site too; call `materialise_aliases_of(\"{anchor}\")` first \
                 to give each site its own copy, then rename"
            )));
        }
        Ok(Some(RenameTarget {
            token_kind,
            parent_kind,
            start: tok_start,
            end: tok_end,
        }))
    }

    /// Splice `replacement` over the key token at `start..end`, then
    /// require the document to re-parse to the old value with exactly
    /// this key renamed. Any failure restores the document.
    fn splice_rename(
        &mut self,
        path: &str,
        segments: &[QuerySegment],
        new_key: &str,
        (start, end): (usize, usize),
        replacement: &str,
    ) -> Result<()> {
        // Snapshot for rollback, and the integrity oracle: the old
        // typed value with exactly this one key renamed in place.
        let snapshot = self.clone();
        let expected = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("validate populated the cache");
            expected_after_rename(value, segments, new_key)?
        };

        // Post-splice guards. Every failure below is reported in
        // `rename_key`'s own terms — a raw loader error would say
        // nothing about the path, the new key, or the rollback.
        if let Err(e) = self.replace_span(start, end, replacement) {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "rename_key: renaming `{path}` to `{new_key}` could not be spliced ({e}); \
                 the document was left unchanged"
            )));
        }

        // `replace_span` has already validated the complete document;
        // compare its typed view against the semantic oracle and roll
        // back on any mismatch.
        if let Err(e) = self.validate() {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "rename_key: renaming `{path}` to `{new_key}` left the document unable to \
                 re-parse ({e}); the document was left unchanged"
            )));
        }
        let matches_expected = *self.as_value() == expected;
        if !matches_expected {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "rename_key: renaming `{path}` to `{new_key}` failed the integrity \
                 check — the edit would change data beyond the single renamed key \
                 (e.g. a duplicate of the old key elsewhere in the mapping); \
                 the document was left unchanged"
            )));
        }
        Ok(())
    }
}

/// The key token a rename replaces, and the node that holds it.
struct RenameTarget {
    token_kind: SyntaxKind,
    parent_kind: SyntaxKind,
    start: usize,
    end: usize,
}

/// Spelling refusals that no scalar style can work around, checked
/// before any resolution so the diagnosis names the argument rather
/// than whatever the splice happened to break.
fn refuse_unusable_key(new_key: &str) -> Result<()> {
    if new_key == MERGE_KEY_SPELLING {
        return Err(Error::Parse(format!(
            "rename_key: `{MERGE_KEY_SPELLING}` cannot be used as a key name — the loader \
             treats any `{MERGE_KEY_SPELLING}` key as a merge directive whatever its quote \
             style, so the renamed entry would not round-trip as a key"
        )));
    }
    if let Some(bad) = first_non_printable(new_key) {
        return Err(Error::Parse(format!(
            "rename_key: the new key contains the non-printable character U+{:04X}, which \
             is outside YAML's printable character set — mapping keys may not carry control \
             characters (tab excepted)",
            bad as u32
        )));
    }
    Ok(())
}

/// The new key's spelling, style-matched to the token it replaces
/// (plain stays plain when the plain spelling re-parses to `new_key`,
/// quoted stays quoted in the same style). In flow context `,` `[` `]`
/// `{` `}` are structural anywhere in a plain scalar, so a plain
/// spelling unsafe there is quoted.
fn rename_spelling(new_key: &str, target: &RenameTarget) -> String {
    let replacement = format_key_for_site(new_key, target.token_kind);
    if target.parent_kind == SyntaxKind::FlowMapping
        && !replacement.starts_with(['"', '\''])
        && !is_plain_safe_in_flow(&replacement)
    {
        format_double_quoted(new_key)
    } else {
        replacement
    }
}

/// Resolve `segments` to the byte span of the *key* token of the
/// mapping entry it addresses, refusing renames that would collide
/// with an existing sibling key.
///
/// The path addresses the entry the same way `set` / `remove` do —
/// it points at the entry's value; the returned span is the entry's
/// key. Mirrors [`entry_line_span`](super::entry_spans::entry_line_span)'s recursion but keeps the key
/// span that resolver discards.
pub(super) fn entry_key_site(
    value: &Value,
    span_tree: &SpanTree,
    segments: &[QuerySegment],
    new_key: &str,
) -> Result<(usize, usize)> {
    // An alias site substitutes the anchor's (value, tree) — the
    // same unwrapping `resolve_span` does for reads. A *write* here
    // would splice the anchor's bytes, which belong to a different
    // entry, so refuse with that diagnosis rather than letting the
    // wrapper fall through to the catch-all "path not found".
    if matches!(span_tree, SpanTree::Alias { .. }) {
        return Err(Error::Parse(
            "rename_key: the path addresses alias-expanded content — an `*name` site reflects \
             the anchor's entries and owns no key bytes of its own; rename the corresponding \
             entry at the anchor's own definition instead"
                .into(),
        ));
    }

    let (head, tail) = segments.split_first().ok_or_else(|| {
        Error::Parse("rename_key requires a non-empty path addressing a mapping entry".into())
    })?;

    // Recurse into nested mappings / sequences until the segment
    // list identifies the entry whose key is being renamed.
    if !tail.is_empty() {
        let (child_value, child_tree) = rename_step(head, value, span_tree)?;
        return entry_key_site(child_value, child_tree, tail, new_key);
    }

    // Final segment — locate this entry's key span in the parent
    // mapping and refuse a rename that would duplicate a sibling.
    match (head, value, span_tree) {
        (QuerySegment::Key(k), Value::Mapping(m), SpanTree::Mapping { entries, .. }) => {
            mapping_key_span(k, m, entries, new_key)
        }
        (QuerySegment::Index(_), _, _) => Err(Error::Parse(
            "rename_key: path must address a mapping entry, not a sequence item".into(),
        )),
        _ => Err(Error::Parse("path not found".into())),
    }
}

/// One step of [`entry_key_site`]'s descent: the child value and its
/// span tree.
fn rename_step<'v>(
    head: &QuerySegment,
    value: &'v Value,
    span_tree: &'v SpanTree,
) -> Result<(&'v Value, &'v SpanTree)> {
    let step = match (head, value, span_tree) {
        (QuerySegment::Key(k), Value::Mapping(m), SpanTree::Mapping { entries, .. }) => {
            let pos = m
                .iter()
                .position(|(mk, _)| mk == k)
                .ok_or_else(|| Error::Parse(format!("path not found: missing key {k:?}")))?;
            let (_, child_tree) = entries.get(pos).ok_or_else(|| {
                // Keys past the span-entry list were introduced
                // by a `<<` merge key — they have no source
                // entry of their own in this mapping. Spelled
                // exactly as the final-segment arm spells it: an
                // intermediate segment is the same condition.
                Error::Parse(format!(
                    "rename_key: key {k:?} was produced by a `<<` merge key and has \
                     no entry of its own to rename in this mapping"
                ))
            })?;
            (
                m.iter().nth(pos).map(|(_, v)| v).expect("pos in range"),
                child_tree,
            )
        }
        (QuerySegment::Index(i), Value::Sequence(seq), SpanTree::Sequence { items, .. }) => (
            seq.get(*i)
                .ok_or_else(|| Error::Parse(format!("path not found: index {i} out of bounds")))?,
            items
                .get(*i)
                .ok_or_else(|| Error::Parse(format!("path not found: index {i} out of bounds")))?,
        ),
        _ => return Err(Error::Parse("path not found".into())),
    };
    Ok(step)
}

/// The source span of key `k` in `m`, refusing a rename to a name that
/// a sibling or a `<<` merge already provides.
fn mapping_key_span(
    k: &str,
    m: &Mapping,
    entries: &[((usize, usize), SpanTree)],
    new_key: &str,
) -> Result<(usize, usize)> {
    let pos = m
        .iter()
        .position(|(mk, _)| mk == k)
        .ok_or_else(|| Error::Parse(format!("path not found: missing key {k:?}")))?;
    if k != new_key && m.contains_key(new_key) {
        // A key beyond the span-entry list came from a `<<`
        // merge: the mapping has no entry of its own by that
        // name, so the result would not be a duplicate — it
        // would be an explicit key *overriding* the merged
        // value. Still refused, but not for that reason.
        let merge_provided = m
            .get_index_of(new_key)
            .is_some_and(|idx| idx >= entries.len());
        if merge_provided {
            return Err(Error::Parse(format!(
                "rename_key: {new_key:?} is provided by a `<<` merge key in this \
                 mapping — renaming {k:?} to it would create an explicit entry that \
                 overrides the merged value instead of renaming in place"
            )));
        }
        return Err(Error::Parse(format!(
            "rename_key: the mapping already has an entry named {new_key:?} — \
             renaming {k:?} would create a duplicate key"
        )));
    }
    let (key_span, _) = entries.get(pos).ok_or_else(|| {
        Error::Parse(format!(
            "rename_key: key {k:?} was produced by a `<<` merge key and has \
             no entry of its own to rename in this mapping"
        ))
    })?;
    Ok(*key_span)
}
