// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Removing an entry or item.

use super::*;

impl Document {
    /// Remove the value at `path` along with its surrounding entry
    /// (key + colon for mappings, `-` indicator for sequences).
    /// Trailing whitespace and the line break are removed too so the
    /// surrounding entries close up with no orphan blank line.
    ///
    /// # What counts as part of the entry
    ///
    /// An entry owns the trivia a reader would say belongs to it, so a
    /// removal leaves no orphan and steals nothing from its neighbours:
    ///
    /// - **Head comment.** A contiguous run of full-line comments
    ///   directly above the entry, at its own indentation, is removed
    ///   with it. Left behind, such a comment does not merely litter —
    ///   it silently becomes documentation for the *next* entry. A blank
    ///   line detaches the run, so a document header set off by one
    ///   survives the removal of the first entry.
    /// - **Kept blank lines.** A keep-chomped (`|+` / `>+`) block
    ///   scalar's trailing blank lines are content, not separation, and
    ///   go with the entry rather than being stranded after it.
    /// - **Trailing comments stay.** A comment *after* the entry's last
    ///   content line lies outside its value span (see
    ///   [`Document::span_at`]) and conventionally documents whatever
    ///   comes next, so it is left in place. A comment *interleaved*
    ///   inside a multi-line value is inside the span and goes with the
    ///   entry.
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// // The comment documenting `database` goes with it …
    /// let mut doc = parse_document("# connection settings\ndatabase:\n  host: x\ncache: 1\n").unwrap();
    /// doc.remove("database").unwrap();
    /// assert_eq!(doc.to_string(), "cache: 1\n");
    ///
    /// // … but one that documents the following entry does not.
    /// let mut doc = parse_document("outer:\n  a: 1\n  # note for next\nnext: 2\n").unwrap();
    /// doc.remove("outer").unwrap();
    /// assert_eq!(doc.to_string(), "  # note for next\nnext: 2\n");
    /// ```
    ///
    /// Coverage (issue #221 sub-ask 4 is complete as of v0.0.23):
    /// - **Multi-line values and nested block collections** are removed
    ///   — the whole entry, from its key / `-` indicator through the
    ///   last line the value owns.
    /// - **Flow-collection members** are removed (`{x: 1, y: 2}` →
    ///   `{y: 2}`, `[1, 2, 3]` → `[1, 3]`). The member's own span goes,
    ///   plus exactly one separator: the comma after it, or — for the
    ///   last member — the comma before it. A separator sitting on
    ///   another line is not matched, so a multi-line flow collection
    ///   refuses rather than splicing something it cannot see.
    /// - **The last entry of a collection** empties that collection
    ///   rather than deleting its bytes: `a:\n  x: 1` becomes
    ///   `a:\n  {}`, and a sole sequence item leaves `[]`. Deleting the
    ///   bytes would leave a dangling `a:`, which re-parses as **null**
    ///   — a type change rather than a removal. The document's trailing
    ///   newline survives.
    ///
    /// Every path except the single-line block fast path is guarded by
    /// an eager re-parse **and** a typed-value oracle (the document
    /// minus exactly this one path); a splice that would change anything
    /// else rolls back and the document is left untouched. The fast path
    /// is kept only where the entry demonstrably owns its whole line,
    /// because the oracle's expectation is wrong for a duplicated key.
    ///
    /// # Errors
    ///
    /// - Path not found.
    /// - The entry sits inside an anchored value with live alias
    ///   references — removing it here would remove it at every
    ///   `*name` site too (#338); call
    ///   [`materialise_aliases_of`](Self::materialise_aliases_of)
    ///   first.
    /// - A flow separator that cannot be located on the member's line.
    /// - The same parse-after-edit errors as
    ///   [`Document::replace_span`]; on failure the document is left
    ///   unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("a: 1\nb: 2\nc: 3\n").unwrap();
    /// doc.remove("b").unwrap();
    /// assert_eq!(doc.to_string(), "a: 1\nc: 3\n");
    /// ```
    pub fn remove(&mut self, path: &str) -> Result<()> {
        self.ensure_cache();
        let segments = parse_query_path(path);
        let removal = {
            let cache = self.cache.borrow();
            let (value, span_tree) = cache.as_ref().expect("ensure_cache populated");
            entry_line_span(value, span_tree, &self.source, &segments, None)?
        };
        // One policy for anchored nodes (#338): an entry inside a value
        // that `*name` sites share disappears from every one of them,
        // so the removal is refused with the same guidance rename_key
        // and the inserters give.
        let removal_start = removal.start();
        // A whole-line removal starts at the line's first byte — before
        // the indentation, which sits outside the anchored content span
        // — so probe from the entry's first content byte instead.
        let probe = removal_start
            + self.source[removal_start..]
                .bytes()
                .take_while(|&b| b == b' ')
                .count();
        self.refuse_inside_aliased_anchor("remove", path, probe)?;
        // What to splice, and what to put back; see `Removal::splice`.
        let (line_start, line_end, _multiline, replacement) = removal.splice();
        // Fast path only when the entry demonstrably owns its line.
        //
        // This used to be `if !multiline`, on the reasoning that
        // deleting one line cannot surprise anyone. A flow collection
        // breaks that: in `a: {x: 1, y: 2}` the entry `a.x` shares a
        // line with its siblings *and* its parent, so "delete the line"
        // removed the whole `a` entry — and for a single-entry
        // document, the whole document — while returning `Ok`. Silent
        // data loss.
        //
        // The test is whether the entry's own key starts the line. If
        // it does, the line is the entry and splicing it is safe. If it
        // does not, something else shares the line and the typed oracle
        // below has to arbitrate.
        //
        // Keeping a fast path at all matters: the oracle compares
        // against "the document with this path absent", which is the
        // wrong expectation for a duplicated key. `remove("k")` on
        // `k: one\nk: two` deletes the winning occurrence and leaves
        // the shadowed one, so the oracle would refuse an edit that is
        // both intended and tested.
        let owns_its_line = matches!(removal, Removal::Line { .. })
            && self
                .key_span(path)
                .is_some_and(|(ks, _)| is_yaml_blank(&self.source[line_start..ks]));
        if !_multiline && owns_its_line {
            return self.replace_span(line_start, line_end, "");
        }

        self.guarded_remove(path, &segments, (line_start, line_end), &replacement)
    }

    /// Splice `replacement` over `start..end` for [`Self::remove`],
    /// guarded by a snapshot, an eager re-parse and the typed oracle.
    pub(super) fn guarded_remove(
        &mut self,
        path: &str,
        segments: &[QuerySegment],
        (start, end): (usize, usize),
        replacement: &str,
    ) -> Result<()> {
        // Multi-line / nested block value: the splice removes several
        // lines, so guard it with a snapshot, an eager re-parse, and a
        // typed oracle — the document with exactly this path removed.
        let expected = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("ensure_cache populated");
            expected_after_remove(value, segments)?
        };
        let snapshot = self.clone();
        if let Err(e) = self.replace_span(start, end, replacement) {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "remove: removing `{path}` could not be spliced ({e}); \
                 the document was left unchanged"
            )));
        }
        if let Err(e) = self.validate() {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "remove: removing `{path}` left the document unable to re-parse ({e}); \
                 the document was left unchanged"
            )));
        }
        if oracle_rejects(&self.as_value(), &expected) {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "remove: removing `{path}` failed the integrity check — the edit would \
                 change data beyond the removed entry; the document was left unchanged"
            )));
        }
        Ok(())
    }
}
