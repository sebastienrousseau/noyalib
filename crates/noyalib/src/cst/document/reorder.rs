// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Swapping and moving sequence items.

use super::*;

impl Document {
    /// Swap two items of the block sequence at `path`, exchanging each
    /// item's **whole entry** — its own lines, its head-comment run
    /// included. Every other item, and the surrounding structure, stay
    /// byte-identical.
    ///
    /// An item owns the same range here that [`remove`](Self::remove)
    /// deletes — `owned_entry_range` computes both. That is deliberate:
    /// the two
    /// have to agree about who a comment belongs to, or the same bytes
    /// are the entry's property under one call and the slot's under the
    /// other. A reorder that moved only value bytes would leave each
    /// comment annotating whichever item landed beneath it, silently
    /// and at `Ok`.
    ///
    /// A **flow** sequence has no per-item lines to exchange, so its
    /// members keep the narrower value-span swap.
    ///
    /// Guarded like the other mutators: after the two splices the
    /// document must re-parse **and** its typed value must equal the
    /// original with exactly items `i` and `j` exchanged, or the edit
    /// is rolled back and the document is left untouched.
    ///
    /// Swapping an index with itself, or two items whose values are
    /// already equal, is a no-op that returns `Ok(())`.
    ///
    /// # Errors
    ///
    /// - `path` does not resolve to a sequence.
    /// - `i` or `j` is out of bounds for that sequence.
    /// - The bytes of an item could not be located.
    /// - The splice would not re-parse, or fails the integrity check
    ///   above (both roll back).
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("- a\n- b\n- c\n").unwrap();
    /// doc.swap_items("", 0, 2).unwrap();
    /// assert_eq!(doc.source(), "- c\n- b\n- a\n");
    /// ```
    ///
    /// A comment travels with the item it documents:
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("# about one\n- one\n# about two\n- two\n").unwrap();
    /// doc.swap_items("", 0, 1).unwrap();
    /// assert_eq!(doc.source(), "# about two\n- two\n# about one\n- one\n");
    /// ```
    pub fn swap_items(&mut self, path: &str, i: usize, j: usize) -> Result<()> {
        let segments = parse_query_path(path);
        self.ensure_cache();
        let len = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("ensure_cache populated");
            sequence_len_at(value, &segments, path)?
        };
        if i >= len || j >= len {
            return Err(Error::Parse(format!(
                "swap_items: index out of bounds for the sequence at `{path}` \
                 (length {len}): requested {i} and {j}"
            )));
        }
        if i == j {
            return Ok(());
        }

        let [(range_i, into_i), (range_j, into_j)] = self.swap_edits(path, i, j)?;

        // Integrity oracle: the old value with items i and j exchanged.
        let expected = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("ensure_cache populated");
            expected_after_swap(value, &segments, i, j, path)?
        };

        self.splice_swap(
            path,
            (i, j),
            [(range_i, into_i.as_str()), (range_j, into_j.as_str())],
            &expected,
        )
    }

    /// The two edits that exchange items `i` and `j`: each range and the
    /// text it receives.
    fn swap_edits(&self, path: &str, i: usize, j: usize) -> Result<[((usize, usize), String); 2]> {
        let (pi, pj) = (item_child_path(path, i), item_child_path(path, j));
        let span_i = self.span_at(&pi).ok_or_else(|| {
            Error::Parse(format!("swap_items: could not locate item {i} of `{path}`"))
        })?;
        let span_j = self.span_at(&pj).ok_or_else(|| {
            Error::Parse(format!("swap_items: could not locate item {j} of `{path}`"))
        })?;

        // What each range receives. Whole entries when both items own
        // their lines; bare value spans for a flow member, which does
        // not.
        let (range_i, range_j, into_i, into_j) = match self.owned_item_ranges(&pi, &pj) {
            Some((ri, rj)) => {
                let (body_i, term_i) = split_line_terminator(&self.source[ri.0..ri.1]);
                let (body_j, term_j) = split_line_terminator(&self.source[rj.0..rj.1]);
                // Each *position* keeps its own line terminator while the
                // bodies move. The last entry of a document may have none,
                // and carrying the breaks along with the bodies would join
                // two lines into one: `- a\n- b` would swap to `- b- a`.
                (
                    ri,
                    rj,
                    format!("{body_j}{term_i}"),
                    format!("{body_i}{term_j}"),
                )
            }
            None => (
                span_i,
                span_j,
                self.source()[span_j.0..span_j.1].to_string(),
                self.source()[span_i.0..span_i.1].to_string(),
            ),
        };
        Ok([(range_i, into_i), (range_j, into_j)])
    }

    /// Apply both edits of [`Self::swap_items`], then require the
    /// document to re-parse to `expected`. Any failure restores it.
    fn splice_swap(
        &mut self,
        path: &str,
        (i, j): (usize, usize),
        [(range_i, into_i), (range_j, into_j)]: [((usize, usize), &str); 2],
        expected: &Value,
    ) -> Result<()> {
        let snapshot = self.clone();
        // Replace the *later* range first so the earlier range's byte
        // offsets stay valid for the second splice.
        let (lo, hi, lo_text, hi_text) = if range_i.0 < range_j.0 {
            (range_i, range_j, into_i, into_j)
        } else {
            (range_j, range_i, into_j, into_i)
        };
        for (span, text) in [(hi, hi_text), (lo, lo_text)] {
            if let Err(e) = self.replace_span(span.0, span.1, text) {
                *self = snapshot;
                return Err(Error::Parse(format!(
                    "swap_items: swapping items {i} and {j} of `{path}` could not be \
                     spliced ({e}); the document was left unchanged"
                )));
            }
        }
        if let Err(e) = self.validate() {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "swap_items: swapping items {i} and {j} of `{path}` left the document \
                 unable to re-parse ({e}); the document was left unchanged"
            )));
        }
        if oracle_rejects(&self.as_value(), expected) {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "swap_items: swapping items {i} and {j} of `{path}` failed the integrity \
                 check — the exchange would change data beyond the two items; \
                 the document was left unchanged"
            )));
        }
        Ok(())
    }

    /// The whole-line ranges the items at `pi` and `pj` own, or `None`
    /// when either has no lines of its own.
    ///
    /// `None` is the flow-member case — `[one, two]`, where the items
    /// share a line with each other and with the brackets — and it is
    /// also the safe answer for a path that does not resolve, leaving
    /// the caller on the value-span path it used before.
    pub(super) fn owned_item_ranges(
        &self,
        pi: &str,
        pj: &str,
    ) -> Option<((usize, usize), (usize, usize))> {
        let cache = self.cache.borrow();
        let (value, span_tree) = cache.as_ref()?;
        let owned = |p: &str| match entry_line_span(
            value,
            span_tree,
            &self.source,
            &parse_query_path(p),
            None,
        ) {
            Ok(Removal::Line { start, end, .. }) => Some((start, end)),
            _ => None,
        };
        let (ri, rj) = (owned(pi)?, owned(pj)?);
        // Two distinct items own disjoint ranges — a comment run between
        // them belongs to the one below it, and `owned_value_end` keeps
        // the one above from claiming it. Checked rather than assumed:
        // overlapping ranges would have the second splice write into
        // bytes the first had already moved, which the typed oracle
        // cannot catch because the result still parses.
        if ri.0 < rj.1 && rj.0 < ri.1 {
            return None;
        }
        Some((ri, rj))
    }

    /// Move the item at `from` to index `to` in the block sequence at
    /// `path`, shifting the items in between by one. The move is
    /// applied as a run of adjacent [`swap_items`](Self::swap_items)
    /// steps, so it inherits that method's guarantees — each item's
    /// whole entry moves, its comments with it, structure is preserved,
    /// and each step is guarded — and the whole move is **atomic**: if
    /// any step is refused, the document is rolled back to its state
    /// before the call.
    ///
    /// Moving an index to itself is a no-op that returns `Ok(())`.
    ///
    /// # Errors
    ///
    /// - `path` does not resolve to a sequence.
    /// - `from` or `to` is out of bounds for that sequence.
    /// - Any underlying swap is refused; the document is left unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    ///
    /// let mut doc = parse_document("- a\n- b\n- c\n- d\n").unwrap();
    /// doc.move_item("", 0, 2).unwrap();
    /// assert_eq!(doc.source(), "- b\n- c\n- a\n- d\n");
    /// ```
    pub fn move_item(&mut self, path: &str, from: usize, to: usize) -> Result<()> {
        let segments = parse_query_path(path);
        self.ensure_cache();
        let len = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("ensure_cache populated");
            sequence_len_at(value, &segments, path)?
        };
        if from >= len || to >= len {
            return Err(Error::Parse(format!(
                "move_item: index out of bounds for the sequence at `{path}` \
                 (length {len}): from {from}, to {to}"
            )));
        }
        if from == to {
            return Ok(());
        }

        let snapshot = self.clone();
        let mut failure = None;
        if from < to {
            for k in from..to {
                if let Err(e) = self.swap_items(path, k, k + 1) {
                    failure = Some(e);
                    break;
                }
            }
        } else {
            let mut k = from;
            while k > to {
                if let Err(e) = self.swap_items(path, k, k - 1) {
                    failure = Some(e);
                    break;
                }
                k -= 1;
            }
        }
        if let Some(e) = failure {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "move_item: moving item {from} to {to} in `{path}` failed ({e}); \
                 the document was left unchanged"
            )));
        }
        Ok(())
    }

    /// The anchor covering byte `pos` that has at least one `*name`
    /// reference, with that reference count.
    ///
    /// `Document::rename_key` uses this to refuse a rename whose
    /// bytes are shared with alias sites *before* splicing, so the
    /// user gets the anchor's name instead of a downstream integrity
    /// complaint. `None` when `pos` is outside every anchored value,
    /// or the anchors covering it have no aliases (then the rename
    /// is local and safe).
    pub(super) fn aliased_anchor_covering(&self, pos: usize) -> Option<(String, usize)> {
        for anchor in self.anchors() {
            let Some((start, end)) = anchored_content_span(&self.green, 0, anchor.mark_span.0)
            else {
                continue;
            };
            if pos < start || pos >= end {
                continue;
            }
            let count = self.aliases_of(&anchor.name).len();
            if count > 0 {
                return Some((anchor.name, count));
            }
        }
        None
    }
}
