// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Replacing a value with a typed scalar or collection.

use super::*;

impl Document {
    /// Replace the value at `path` with a typed [`Value`], formatting
    /// the YAML fragment to match the existing scalar style at the
    /// target site.
    ///
    /// Style matching:
    /// - `PlainScalar` — emit plain when safe, double-quoted otherwise.
    /// - `SingleQuotedScalar` — wrap in `'…'` (only string values).
    /// - `DoubleQuotedScalar` — wrap in `"…"` with standard escapes
    ///   (only string values).
    /// - `LiteralScalar` / `FoldedScalar` — a single-line replacement is
    ///   emitted plain (or quoted when unsafe); a multi-line one is
    ///   re-emitted as a literal block when representable, and refused
    ///   otherwise. Folded style is not yet reproduced — a changed value
    ///   at a `>` site comes back `|` or plain.
    ///
    /// Setting a value equal to the one already loaded is a **no-op**:
    /// the source is left byte-identical, so the author's spelling
    /// (`1.10`, `0x1F`, `~`, an implicit null, a `>-` folded scalar)
    /// survives a save that does not change the value. Equality is
    /// [`Value`]'s own, so whether `1.0` over a loaded `1` is a no-op
    /// follows `Number`'s `PartialEq` for the active features.
    ///
    /// Non-string values (numbers, booleans, null) are emitted plain
    /// regardless of the existing style — quoting them would change
    /// the parsed type round-trip.
    ///
    /// Inside a `[…]` / `{…}` flow collection the same styles apply,
    /// except that a plain spelling is also refused when the string
    /// contains `,` `[` `]` `{` or `}` (structural anywhere in flow
    /// context), and a multi-line string is double-quoted with `\n`
    /// escapes, because block scalars do not exist in flow context:
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    /// use noyalib::Value;
    ///
    /// let mut doc = parse_document("m: {a: 1, b: 2}\n").unwrap();
    /// doc.set_value("m.a", &Value::String("x, y".into())).unwrap();
    /// assert_eq!(doc.to_string(), "m: {a: \"x, y\", b: 2}\n");
    /// doc.set_value("m.b", &Value::String("two\nlines".into())).unwrap();
    /// assert_eq!(doc.to_string(), "m: {a: \"x, y\", b: \"two\\nlines\"}\n");
    /// ```
    ///
    /// # Filling in an implicit null
    ///
    /// An absent block-mapping value (`a:`) or empty sequence item (`- `) has
    /// no bytes to replace, so the value is *inserted* after the `:` / `-`
    /// instead — before any comment on the line, and with no style to inherit,
    /// so the neighbour rule above decides the spelling on its own.
    /// [`span_at`](Self::span_at) still reports `None` there: the node has
    /// nothing to read, which is a separate question from where a write goes.
    ///
    /// # A trailing comment beside a new block literal
    ///
    /// A multi-line string is written as a literal block scalar, which
    /// runs to the end of its last content line. A comment that trailed
    /// the old one-line value (`title: Hello # note`) therefore moves to
    /// the block scalar's header line, where YAML permits one:
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    /// use noyalib::Value;
    ///
    /// let mut doc = parse_document("title: Hello # note\n").unwrap();
    /// doc.set_value("title", &Value::String("multi\nline".into())).unwrap();
    /// assert_eq!(doc.to_string(), "title: |- # note\n  multi\n  line\n");
    /// assert_eq!(doc.as_value()["title"].as_str(), Some("multi\nline"));
    /// ```
    ///
    /// # Collections (#328)
    ///
    /// A `Value::Sequence` / `Value::Mapping` replaces an existing
    /// **collection** node in that node's own style — flow stays flow
    /// (`tags: [a, b]` set to `[a, c]` emits `tags: [a, c]`), block
    /// stays block at the old value's column. The splice is verified
    /// to load back as the document with exactly this path replaced,
    /// or it is rolled back. Replacing a *scalar* with a collection is
    /// still refused: a value that must move onto its own lines is a
    /// layout decision `set` expresses with a fragment.
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    /// use noyalib::{Value, from_str};
    ///
    /// let mut doc = parse_document("tags: [a, b]\nname: x\n").unwrap();
    /// let tags: Value = from_str("[a, c]").unwrap();
    /// doc.set_value("tags", &tags).unwrap();
    /// assert_eq!(doc.to_string(), "tags: [a, c]\nname: x\n");
    /// ```
    ///
    /// # Anchored nodes (#338)
    ///
    /// A write into a value that `*name` alias sites share lands at
    /// every one of them, so it is refused — the same policy
    /// [`rename_key`](Self::rename_key), [`remove`](Self::remove) and
    /// the inserters follow. Call
    /// [`materialise_aliases_of`](Self::materialise_aliases_of) first
    /// to give each site its own copy. Setting a value **equal** to
    /// the current one stays a no-op wherever it points.
    ///
    /// # Errors
    ///
    /// - Path not found.
    /// - The target sits inside an anchored value with live alias
    ///   references.
    /// - Target is a block scalar being replaced by a multi-line
    ///   string it cannot represent.
    /// - Caller passed a `Sequence` / `Mapping` and the target is a
    ///   scalar (use `set` with a pre-formatted fragment to grow a
    ///   scalar into a collection).
    /// - The same errors as [`Document::replace_span`] otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use noyalib::cst::parse_document;
    /// use noyalib::Value;
    ///
    /// let mut doc = parse_document("name: noyalib\nversion: 0.0.1\n").unwrap();
    /// doc.set_value("version", &Value::String("0.0.2".into())).unwrap();
    /// assert_eq!(doc.to_string(), "name: noyalib\nversion: 0.0.2\n");
    ///
    /// // An equal value does not touch the bytes.
    /// let mut doc = parse_document("ratio: 1.10\n").unwrap();
    /// doc.set_value("ratio", &Value::from(1.1_f64)).unwrap();
    /// assert_eq!(doc.to_string(), "ratio: 1.10\n");
    /// ```
    pub fn set_value(&mut self, path: &str, value: &Value) -> Result<()> {
        let ((s, e), alias_target) = self.write_span_resolved(path)?;
        // A value equal to the one already there is a no-op, and a no-op
        // must leave the bytes alone: re-rendering an equal value through
        // the formatter rewrites spellings the author chose (`1.10` to
        // `1.1`, `0x1F` to `31`, `+1` to `1`, `~` to `null`, a `>-`
        // folded scalar to a plain one) without changing the loaded
        // document (#337). `write_span` has already vetted the path, so
        // alias refusals and path errors are unaffected.
        let segments = parse_query_path(path);
        let target_is_collection = {
            self.ensure_cache();
            let cache = self.cache.borrow();
            let (root, _) = cache.as_ref().expect("ensure_cache populated");
            let current = typed_value_at(root, &segments);
            if current == Some(value) {
                return Ok(());
            }
            matches!(current, Some(Value::Sequence(_) | Value::Mapping(_)))
        };
        // A collection value replaces a collection node in the node's
        // own style — flow stays flow, block stays block (#328). The
        // scalar formatter below cannot spell one, so branch off here.
        // An alias-valued entry takes a scalar replacement only: the
        // token is one leaf, and a collection grown in its place is not
        // an in-place edit.
        if matches!(value, Value::Sequence(_) | Value::Mapping(_)) {
            refuse_collection_over_alias_token(path, alias_target)?;
            return self.replace_collection_value(path, value, s, e);
        }
        // One policy for anchored nodes (#338): a write into a value
        // that `*name` sites share lands at every one of them, so it is
        // refused with the same guidance rename_key and the inserters
        // give. (An equal value already returned above: a no-op is
        // harmless wherever it points.)
        self.refuse_inside_aliased_anchor("set_value", path, s)?;
        // A block collection occupies its own lines, and the resolver
        // widens its span to the first of them
        // (`extend_to_line_start`) so that a *read* slice is uniformly
        // indented and re-parses to the value it denotes. A scalar
        // spliced over that span therefore starts where the collection's
        // line started, which is the key's own column: `k:` / `  a: 1`
        // came back as `k:` / `5`. This parser reads that; PyYAML and
        // libyaml reject it, and one level down it surfaces as an
        // "inconsistent indentation" error over a document that has
        // none.
        //
        // The value goes where the collection's content sat instead, one
        // indent step past the key when the collection sat at the key's
        // own column. That is the correction `remove` already makes when
        // it empties a sole entry, and it is what `set_value` already
        // does for a scalar that was on its own line (`k:` / `  hello`
        // becomes `k:` / `  5`): the new value goes where the old value's
        // content began. This is the one span that had been widened past
        // that rule.
        let own_line = target_is_collection
            && !segments.is_empty()
            && s != e
            && s == start_of_line(&self.source, s);
        // An empty span is an implicit null's insertion point, not a value to
        // overwrite: there is no scalar leaf there to read a style from, and
        // no `: ` separator either, since the span starts right after the
        // indicator. Everything else about the site — the neighbours, the
        // column — is read the same way.
        let filling_in = s == e;
        let ctx = self.scalar_site(s, own_line, filling_in || own_line || alias_target)?;
        let entry_col = ctx.entry_col;
        let fragment = format_value_for_site(value, &ctx)?;
        // A block literal owns every byte through the end of its last
        // content line, so a comment that trailed the old one-line value
        // would be swallowed into the new value. Move it onto the header
        // line, where YAML allows a comment, and widen the splice to
        // cover it (#333).
        let (fragment, e) = match trailing_comment_span(&self.source, e) {
            Some((comment_start, line_end)) if fragment.starts_with('|') => (
                hoist_comment_onto_header(&fragment, &self.source[comment_start..line_end]),
                line_end,
            ),
            _ => (fragment, e),
        };
        let fragment = if filling_in {
            fill_in(&fragment)
        } else if own_line {
            // The splice starts at the line's first byte, so the fragment
            // carries the indentation itself. A block literal's body already
            // sits at `entry_col + 2`; only its header line needs placing.
            format!("{}{fragment}", " ".repeat(entry_col))
        } else {
            fragment
        };
        // Last, so it covers the block literal, the single-quoted
        // multi-line scalar and the hoisted comment above alike.
        let fragment = respell_breaks(&fragment, document_break(&self.source));
        self.replace_span(s, e, &fragment)
    }

    /// The site context for a scalar written at `s`. `no_style_intent`
    /// is set when there are no existing bytes whose quoting should be
    /// kept: an implicit null, a span widened to a line start, or an
    /// alias token.
    fn scalar_site(&self, s: usize, own_line: bool, no_style_intent: bool) -> Result<SiteContext> {
        let kind = if no_style_intent {
            // No existing bytes means no quoting *intent* to preserve, which
            // is exactly the state `PlainScalar` denotes to the neighbour rule
            // below. A span widened to a line start has none either: the leaf
            // there is the indentation, which `is_block_site` rejects and the
            // formatter reports as "target site is not a scalar leaf" — which
            // is why a *string* over a block collection errored while a number
            // corrupted, the arm disagreeing with itself. An alias token being
            // replaced carries no quoting intent for the incoming scalar
            // either.
            SyntaxKind::PlainScalar
        } else {
            leaf_kind_at(&self.green, s).ok_or_else(|| {
                Error::Parse("could not locate green-tree leaf at target span".into())
            })?
        };
        // Neighbour-aware styling: when the site is currently emitted
        // plain (so there is no quoting *intent* to preserve) and a
        // sibling style dominates the surrounding `BlockMapping`,
        // match the neighbours.
        let neighbour = if own_line {
            // At a line start the sibling walk resolves the *inner*
            // collection, so it would hand back the quoting style of the
            // value being replaced.
            None
        } else {
            sibling_dominant_scalar_kind(&self.green, s).filter(|_| kind == SyntaxKind::PlainScalar)
        };
        let entry_col = if own_line {
            own_line_replacement_column(&self.source, s, self.indent_unit())
        } else {
            entry_indent_column(&self.source, s)
        };
        let ctx = SiteContext {
            kind,
            neighbour,
            entry_col,
            in_flow: in_flow_collection(&self.green, s),
        };
        Ok(ctx)
    }

    /// The collection arm of [`set_value`](Self::set_value) (#328): a
    /// `Value::Sequence` / `Value::Mapping` replaces an existing
    /// collection node in that node's own style. `tags: [a, b]` set to
    /// `[a, c]` stays flow; a block sequence stays block, re-indented
    /// to the old value's column. The candidate document is parsed and
    /// compared against the expected typed value (the document with
    /// exactly this path replaced) *before* the splice, so a rendering
    /// the site cannot hold leaves the source byte-identical.
    ///
    /// Replacing a **scalar** with a collection is still refused — a
    /// value that must move onto its own lines is a layout decision
    /// `grow_value` expresses that layout decision explicitly.
    pub(super) fn replace_collection_value(
        &mut self,
        path: &str,
        value: &Value,
        s: usize,
        e: usize,
    ) -> Result<()> {
        let segments = parse_query_path(path);
        let (expected, tree_span) = {
            self.ensure_cache();
            let cache = self.cache.borrow();
            let (root, span_tree) = cache.as_ref().expect("ensure_cache populated");
            if !matches!(
                typed_value_at(root, &segments),
                Some(Value::Sequence(_) | Value::Mapping(_))
            ) {
                return Err(Error::Parse(
                    "set_value cannot replace a scalar with a collection (use `grow_value` \
                     to re-shape the entry, or `set` with a fragment)"
                        .into(),
                ));
            }
            let mut expected = root.clone();
            match path_value_mut(&mut expected, &segments) {
                Some(slot) => *slot = value.clone(),
                None => return Err(Error::Parse(format!("path not found: {path}"))),
            }
            let tree_span = resolve_span(root, span_tree, &segments)
                .map(|((s, e), _)| (content_start(&self.source, s, e), e));
            (expected, tree_span)
        };
        // The green resolver mis-spans an indentless block sequence
        // (`tags:\n- a`), so prefer the loader's span tree for
        // collection nodes; then step past any leading indent the span
        // swept up, so the splice starts at the node's first byte and
        // the column below is the node's own.
        let (s, e) = tree_span.map_or((s, e), |(ts, te)| trim_value_span(&self.source, ts, te));
        let s = s + self.source[s..e].bytes().take_while(|&b| b == b' ').count();
        // One policy for anchored nodes (#338): a write into a value
        // that `*name` sites share is refused with the same guidance
        // every other mutator gives.
        self.refuse_inside_aliased_anchor("set_value", path, s)?;
        // The node's own style decides the rendering: a `[` / `{` at
        // the span start, or any flow ancestor, means flow (block
        // collections cannot nest inside flow ones).
        let flow_site = matches!(self.source.as_bytes().get(s), Some(b'[' | b'{'))
            || in_flow_collection(&self.green, s);
        let fragment = if flow_site {
            self.render_flow_collection(value)?
        } else {
            // Block rendering starts at column 0; shift every
            // continuation line to the old value's own column so the
            // fragment sits where the node it replaces sat.
            let line_start = self.source[..s].rfind('\n').map_or(0, |i| i + 1);
            self.render_block_collection(value, s - line_start)?
        };
        self.collection_oracle_splice("set_value", path, &expected, s, e, &fragment)
    }

    /// A collection rendered flow, on one line, for a flow site.
    pub(super) fn render_flow_collection(&self, value: &Value) -> Result<String> {
        let cfg = crate::SerializerConfig::new().flow_style(crate::FlowStyle::Flow);
        Ok(crate::to_string_value_with_config(value, &cfg)?
            .trim_end_matches('\n')
            .to_owned())
    }

    /// A collection rendered block at the document's
    /// [`indent_unit`](Self::indent_unit), with every continuation line
    /// shifted to `column` so the fragment sits where its site sits.
    pub(super) fn render_block_collection(&self, value: &Value, column: usize) -> Result<String> {
        let cfg = crate::SerializerConfig::new()
            .indent(self.indent_unit())
            .flow_style(crate::FlowStyle::Block);
        let rendered = crate::to_string_value_with_config(value, &cfg)?;
        let pad = " ".repeat(column);
        Ok(rendered
            .trim_end_matches('\n')
            .replace('\n', &format!("\n{pad}")))
    }

    /// Verify, then splice, a rendered collection `fragment` over
    /// `s..e`: the candidate must re-parse and load back as `expected`
    /// — the document with exactly the one path replaced — or the
    /// source is left byte-identical. `what` names the calling mutator
    /// in the refusals.
    pub(super) fn collection_oracle_splice(
        &mut self,
        what: &str,
        path: &str,
        expected: &Value,
        s: usize,
        e: usize,
        fragment: &str,
    ) -> Result<()> {
        // The scalar arm's rule, on the arms that render through the
        // serializer. It must land *here*, above the candidate: the
        // oracle proves something only if the bytes it parses are the
        // bytes that get spliced.
        let fragment = respell_breaks(fragment, document_break(&self.source));
        // Oracle before the splice: the candidate must load back as
        // the document with exactly this one path replaced.
        let mut candidate = String::with_capacity(self.source.len() + fragment.len());
        candidate.push_str(&self.source[..s]);
        candidate.push_str(&fragment);
        candidate.push_str(&self.source[e..]);
        let reparsed = parse_document_inner(&candidate, self.config.clone()).map_err(|err| {
            Error::Parse(format!(
                "{what}: replacing `{path}` with the rendered collection would not \
                 re-parse ({err}); the document was left unchanged"
            ))
        })?;
        if oracle_rejects(&reparsed.as_value(), expected) {
            return Err(Error::Parse(format!(
                "{what}: replacing `{path}` failed the integrity check — the rendered \
                 collection did not load back as the value given; the document was left \
                 unchanged"
            )));
        }
        self.replace_span(s, e, &fragment)
    }
}
