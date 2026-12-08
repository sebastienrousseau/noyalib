// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Replacing the value at a path.

use super::*;

impl Document {
    /// Replace the value at `path` with `fragment`.
    ///
    /// `fragment` is spliced verbatim into the source — the caller
    /// supplies the YAML representation. This deliberately matches no
    /// scalar style automatically; choose double-quoted, plain, or
    /// block style to suit.
    ///
    /// # Prefer [`Document::set_value`] for values
    ///
    /// Verbatim means the fragment is YAML, not text. `set(p, "true")`
    /// writes the boolean, `set(p, "")` writes null, and
    /// `set(p, "v # x")` writes `v` with a comment after it. If you
    /// have a *value* rather than a spelling, [`set_value`] renders it
    /// — quoting, escaping and choosing a block style as needed — so
    /// it reads back as exactly what you passed in.
    ///
    /// [`set_value`]: Document::set_value
    ///
    /// # The fragment cannot reach outside `path`
    ///
    /// A fragment containing a newline could previously give the
    /// document new entries:
    ///
    /// ```text
    /// set("a", "v\nc: 3")  on  "a: 1\nb: 2\n"   ->   a: v
    ///                                                  c: 3
    ///                                                  b: 2
    /// ```
    ///
    /// The re-parse guard could not catch that, because the result is
    /// valid YAML. An oracle now checks that restoring the original
    /// value at `path` reproduces the original document; if the
    /// fragment changed anything elsewhere, the edit is refused and the
    /// document is left untouched. Restructuring the target itself —
    /// scalar to mapping, say — remains allowed.
    ///
    /// # Structurally invalid fragments are atomic failures
    ///
    /// The splice is verbatim, but the complete document is validated
    /// before the edit commits. A fragment that is not a well-formed
    /// YAML node returns an error and leaves the document unchanged:
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("a: 1\nb: 2\n").unwrap();
    /// assert!(doc.set("a", "[unclosed").is_err());
    /// assert_eq!(doc.to_string(), "a: 1\nb: 2\n");
    /// assert!(doc.validate().is_ok());
    /// ```
    ///
    /// [`Document::set_value`] and the other `_value` mutators remain
    /// preferable when the caller already has a typed value because
    /// they do not need to interpret a YAML fragment.
    ///
    /// # Errors
    ///
    /// - `Error::Parse(...)` with "path not found" if `path` does
    ///   not resolve in the current document.
    /// - The same errors as [`Document::replace_span`] otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("name: foo\nversion: 0.0.1\n").unwrap();
    /// doc.set("version", "0.0.2").unwrap();
    /// assert_eq!(doc.to_string(), "name: foo\nversion: 0.0.2\n");
    /// ```
    pub fn set(&mut self, path: &str, fragment: &str) -> Result<()> {
        let (s, e) = self.write_span(path)?;

        // Verbatim splicing is this method's contract, and a fragment
        // that legitimately restructures the *target* — scalar to
        // mapping, say — must keep working. What must not happen is a
        // fragment reaching outside the target:
        //
        //     set("a", "v\nc: 3")  on  "a: 1\nb: 2\n"
        //
        // spliced a newline and gave the document a new key `c`. The
        // re-parse guard cannot see it, because the result is valid
        // YAML — just not the document anyone asked for.
        //
        // The oracle: take the edited document, put the original value
        // back at `path`, and require the result to equal the original
        // document. Anything the fragment changed elsewhere survives
        // that restoration and shows up as a mismatch.
        //
        // Callers wanting a value rendered safely should use
        // `set_value`, which quotes and picks a scalar style.
        self.ensure_cache();
        let segments = parse_query_path(path);
        let before_shape = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("ensure_cache populated");
            shape_excluding(value, &segments)
        };

        let snapshot = self.clone();
        // Filling in an implicit null: the span abuts the `:` / `-`, so the
        // separator is this writer's to supply. Splicing stays verbatim.
        let filled;
        let fragment = if s == e {
            filled = fill_in(fragment);
            filled.as_str()
        } else {
            fragment
        };
        self.replace_span(s, e, fragment)?;

        let after_shape = shape_excluding(&self.as_value(), &segments);
        if after_shape != before_shape {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "set: the fragment for `{path}` added or removed entries \
                 elsewhere in the document — it was left unchanged. Use \
                 `set_value` to write a value without splicing YAML."
            )));
        }

        // The shape fingerprint above cannot see a *shadowed* sibling. A
        // fragment can only add lines, so it cannot reshape `b` in place
        // — but it can write a second `b`, and duplicate keys collapse
        // when the document is loaded, leaving the fingerprint identical:
        //
        //     set("a", "2\nb: changed")  on  "a: 1\nb:\n  c: 1\n"
        //
        // used to return `Ok` and produce a document with two `b` keys.
        //
        // Duplicate keys are legal here and some documents carry them on
        // purpose, so the test is not "are there duplicates" but "did
        // this edit introduce one": clean before and dirty after.
        if !duplicate_keys_present(&snapshot.source, &self.config)
            && duplicate_keys_present(&self.source, &self.config)
        {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "set: the fragment for `{path}` introduced a duplicate key, \
                 shadowing an entry elsewhere in the document — it was left \
                 unchanged. Use `set_value` to write a value without \
                 splicing YAML."
            )));
        }
        Ok(())
    }

    /// Resolve `path` to a byte span for a **write**, refusing when the value
    /// is (or resolves through) an alias reference.
    ///
    /// `span_at` resolves an alias *through* to its anchor's value span (issue
    /// #149) — the right target for a read, but splicing there would rewrite
    /// the **anchor's** bytes, a different key. The green-tree fast path never
    /// yields an alias (it bails on `AliasMark`), so only the typed-cache
    /// fallback can; `resolve_span`'s `through_alias` flag is the single source
    /// of truth for that, so the two paths cannot disagree.
    pub(super) fn write_span(&self, path: &str) -> Result<(usize, usize)> {
        self.write_span_resolved(path).map(|(span, _)| span)
    }

    /// [`write_span`](Self::write_span), also saying whether the span is
    /// the `*name` token of an alias-valued entry. Replacing that token
    /// is the one alias write that touches only the addressed entry; a
    /// path that resolves *through* an alias is still refused here.
    pub(super) fn write_span_resolved(&self, path: &str) -> Result<((usize, usize), bool)> {
        let segments = parse_query_path(path);
        if let Some((s, e)) = resolve_path_in_green(&self.green, &segments, &self.source) {
            return Ok((trim_value_span(&self.source, s, e), false));
        }
        self.ensure_cache();
        let cache = self.cache.borrow();
        let (value, span_tree) = cache.as_ref().expect("ensure_cache populated");
        let ((s, e), hit) = resolve_span(value, span_tree, &segments)
            .ok_or_else(|| Error::Parse(format!("path not found: {path}")))?;
        match hit {
            // The entry's own value byte in the source is the reference
            // token; replacing it is what "replace the alias explicitly"
            // means, and it edits nothing the path does not name.
            AliasHit::Target { at } => return Ok((at, true)),
            AliasHit::Through => {
                return Err(Error::Parse(format!(
                    "cannot set `{path}`: its value resolves through an alias \
                     reference to the anchor's bytes, which belong to a different \
                     key; edit the anchor definition instead"
                )));
            }
            AliasHit::No => {}
        }
        let s = content_start(&self.source, s, e);
        if s == e {
            return implicit_null_insertion_point(&self.source, s)
                .map(|span| (span, false))
                .ok_or_else(|| Error::Parse(format!("path not found: {path}")));
        }
        Ok((trim_value_span(&self.source, s, e), false))
    }
}
