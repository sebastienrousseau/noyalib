// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Parsing entry points and the source-span helpers they share.

use super::*;

/// Parse a YAML stream into an editable [`Document`].
///
/// Runs under the default parser configuration — the same limits
/// as [`crate::from_str`]. Use [`parse_document_with_config`] to
/// change them.
///
/// # Errors
///
/// Returns the same parse errors as [`crate::from_str`] — the green
/// tree is built off the same scanner, so every strictness fix in
/// the regular parser applies here too.
///
/// # Examples
///
/// ```
/// use noyalib::cst::parse_document;
///
/// assert_eq!(parse_document("a: 1\n").unwrap().to_string(), "a: 1\n");
/// ```
pub fn parse_document(input: &str) -> Result<Document> {
    parse_document_inner(input, ParseConfig::default())
}

/// Parse one YAML document into an editable [`Document`] under `config`,
/// mirroring [`crate::from_str_with_config`].
///
/// The document keeps the configuration: every later re-parse of
/// its source — the typed view behind [`Document::as_value`],
/// [`Document::validate`], the safety-net re-parse an edit falls
/// back to, and the value guard on comment edits — runs under the
/// same limits. A document that only opens with a relaxed budget
/// therefore stays readable and editable after its first edit
/// instead of tripping the default limits on the next read.
///
/// Every knob of [`ParserConfig`] applies: the resource budgets,
/// the alias-to-anchor ratio heuristic, the duplicate-key and
/// merge-key policies, the schema toggles, and any policies.
///
/// # Errors
///
/// Returns the same parse errors as [`crate::from_str_with_config`]
/// under the same configuration, including rejection of a stream with
/// more than one document. Use [`parse_stream_with_config`] for streams.
///
/// # Examples
///
/// A values file that reuses each anchored default block more than
/// ten times trips the default alias-to-anchor ratio heuristic
/// (`Some(10.0)`) even though it is ordinary, valid YAML. Disable
/// the heuristic and keep every absolute budget:
///
/// ```
/// use noyalib::cst::{parse_document, parse_document_with_config};
/// use noyalib::{BudgetBreach, Error, ParserConfig};
///
/// let mut src = String::from("base: &b\n  k: v\ntenants:\n");
/// for i in 0..11 {
///     src.push_str(&format!("  t{i}:\n    <<: *b\n"));
/// }
///
/// assert!(matches!(
///     parse_document(&src),
///     Err(Error::Budget(BudgetBreach::AliasAnchorRatio { .. }))
/// ));
///
/// let cfg = ParserConfig::new().alias_anchor_ratio(None);
/// let doc = parse_document_with_config(&src, &cfg).unwrap();
/// assert_eq!(doc.to_string(), src);
/// assert_eq!(doc.as_value()["tenants"]["t10"]["k"].as_str(), Some("v"));
/// ```
pub fn parse_document_with_config(input: &str, config: &ParserConfig) -> Result<Document> {
    parse_document_inner(input, ParseConfig::from(config))
}

/// Shared body of [`parse_document`] and
/// [`parse_document_with_config`]: parse under `config` and hand the
/// configuration to the document for its own re-parses.
pub(super) fn parse_document_inner(input: &str, config: ParseConfig) -> Result<Document> {
    let parsed = parse_full(input, &config)?;
    Ok(Document {
        source: parsed.source,
        green: parsed.green,
        // Initial parse already produced the typed view — seed the
        // cache so the first read after a fresh parse is free.
        cache: core::cell::RefCell::new(Some((parsed.value, parsed.span_tree))),
        last_repair_scope: core::cell::Cell::new(None),
        config,
    })
}

/// Parse a YAML stream and return one [`Document`] per logical
/// document.
///
/// Boundaries follow YAML 1.2.2 §9.1: an explicit `...` end marker
/// closes the current document, and a fresh `---` opens the next.
/// Trivia (comments, blank lines) between an explicit `...` and the
/// next document is treated as the next document's prologue;
/// trailing trivia at end-of-stream is attached to the last
/// document so concatenating each document's source reproduces the
/// original input byte-for-byte.
///
/// # Errors
///
/// Same as [`parse_document`].
///
/// # Examples
///
/// Single document:
///
/// ```
/// use noyalib::cst::parse_stream;
///
/// let src = "---\nfoo: 1\n";
/// let docs = parse_stream(src).unwrap();
/// assert_eq!(docs.len(), 1);
/// assert_eq!(docs[0].to_string(), src);
/// ```
///
/// Two documents — split on `---`:
///
/// ```
/// use noyalib::cst::{parse_stream, Document};
///
/// let src = "---\nfoo: 1\n---\nbar: 2\n";
/// let docs = parse_stream(src).unwrap();
/// assert_eq!(docs.len(), 2);
/// assert_eq!(docs[0].as_value()["foo"].as_i64(), Some(1));
/// assert_eq!(docs[1].as_value()["bar"].as_i64(), Some(2));
/// let joined: String = docs.iter().map(Document::source).collect();
/// assert_eq!(joined, src);
/// ```
pub fn parse_stream(input: &str) -> Result<Vec<Document>> {
    parse_stream_inner(
        input,
        &ParseConfig::default(),
        ParserConfig::default().max_stream_bytes,
    )
}

/// Parse a YAML stream into one [`Document`] per logical document
/// under `config`, mirroring [`crate::load_all_with_config`].
///
/// Boundaries are found exactly as in [`parse_stream`]; each
/// document is then parsed as by [`parse_document_with_config`] and
/// keeps the configuration for its own re-parses.
///
/// # Errors
///
/// Same as [`parse_document_with_config`].
///
/// # Examples
///
/// ```
/// use noyalib::cst::{parse_stream_with_config, Document};
/// use noyalib::ParserConfig;
///
/// let cfg = ParserConfig::new().alias_anchor_ratio(None);
/// let src = "---\nfoo: 1\n---\nbar: 2\n";
/// let docs = parse_stream_with_config(src, &cfg).unwrap();
/// assert_eq!(docs.len(), 2);
/// let joined: String = docs.iter().map(Document::source).collect();
/// assert_eq!(joined, src);
/// ```
pub fn parse_stream_with_config(input: &str, config: &ParserConfig) -> Result<Vec<Document>> {
    parse_stream_inner(input, &ParseConfig::from(config), config.max_stream_bytes)
}

/// Shared body of [`parse_stream`] and [`parse_stream_with_config`].
///
/// Each document is parsed from its own slice of `input`, so an error's
/// locations come back relative to that slice; they are re-anchored on
/// `input` before the error is returned, so a caller sees the same
/// positions the typed loaders report for the same bytes.
///
/// The stream as a whole is held to `max_stream_bytes` and its
/// document count to `max_documents`, both checked before any document
/// is parsed; each document is held to `max_document_length` by
/// [`parse_full`].
pub(crate) fn parse_stream_inner(
    input: &str,
    config: &ParseConfig,
    max_stream_bytes: usize,
) -> Result<Vec<Document>> {
    if input.len() > max_stream_bytes {
        return Err(Error::Parse(format!(
            "stream of {} bytes exceeds max_stream_bytes of {max_stream_bytes}",
            input.len()
        )));
    }
    let bounds = document_boundaries(input, config)?;
    if bounds.len() <= 1 {
        return Ok(vec![parse_document_inner(input, config.clone())?]);
    }
    let documents = bounds.iter().filter(|(s, e)| s != e).count();
    if documents > config.max_documents {
        return Err(Error::Budget(crate::BudgetBreach::MaxDocuments {
            limit: config.max_documents,
            observed: documents,
        }));
    }
    // One tally for the whole stream, so `max_events`, `max_nodes`,
    // `max_total_scalar_bytes` and `max_merge_keys` hold across
    // documents as they do in `load_all`. Each document keeps a config
    // without it: its later re-parses (edits) are charged on their own.
    let mut shared = config.clone();
    shared.stream_tally = Some(Arc::default());
    let mut out = Vec::with_capacity(bounds.len());
    for (s, e) in bounds {
        if s == e {
            continue;
        }
        let mut doc = parse_document_inner(&input[s..e], shared.clone())
            .map_err(|err| cross_document_anchor_hint(err.relocate(input, s), &input[..s]))?;
        doc.config.stream_tally = None;
        out.push(doc);
    }
    Ok(out)
}

/// When an alias names an anchor that an earlier document defined,
/// point at that definition: each document is parsed from its own
/// slice, so the parser cannot know, but the error should say it the
/// way the typed loaders do (YAML 1.2.2 §3.2.2.2: anchors do not cross
/// `---`).
pub(super) fn cross_document_anchor_hint(err: Error, earlier: &str) -> Error {
    let Error::UnknownAnchorAt {
        name,
        location,
        suggestion: None,
    } = err
    else {
        return err;
    };
    let needle = format!("&{name}");
    let mut from = 0;
    let mut found = None;
    while let Some(i) = earlier[from..].find(&needle) {
        let at = from + i;
        let end = at + needle.len();
        let after_ok = earlier[end..]
            .chars()
            .next()
            .is_none_or(|c| YAML_BLANK.contains(&c) || matches!(c, ',' | '[' | ']' | '{' | '}'));
        let before_ok = at == 0
            || earlier[..at].chars().next_back().is_some_and(|c| {
                YAML_BLANK.contains(&c) || matches!(c, '-' | ',' | '[' | '{' | '?' | ':')
            });
        if after_ok && before_ok {
            found = Some(at);
        }
        from = end;
    }
    Error::UnknownAnchorAt {
        name: name.clone(),
        location,
        suggestion: found.map(|at| (name, Location::from_index(earlier, at))),
    }
}

pub(super) fn walk_tokens(
    node: &GreenNode,
    base: usize,
    visit: &mut dyn FnMut(SyntaxKind, core::ops::Range<usize>),
) {
    let mut pos = base;
    for child in node.children() {
        let len = child.text_len();
        match child {
            GreenChild::Token { kind, .. } => {
                visit(*kind, pos..pos + len);
            }
            GreenChild::Node(inner) => walk_tokens(inner, pos, visit),
        }
        pos += len;
    }
}

// ── Path resolution ─────────────────────────────────────────────────

pub(super) fn trim_trailing_blank(source: &str, start: usize, mut end: usize) -> (usize, usize) {
    let bytes = source.as_bytes();
    while end > start {
        match bytes[end - 1] {
            b' ' | b'\t' | b'\n' | b'\r' => end -= 1,
            _ => break,
        }
    }
    (start, end)
}

/// Trim trailing separator whitespace from a *value* span, except for
/// keep-chomped (`|+` / `>+`) block scalars, whose trailing line breaks are
/// content rather than separation. Trimming those would yield a slice that
/// re-parses to a shorter, different value (`"kept\n"` instead of the true
/// `"kept\n\n\n"`).
pub(super) fn trim_value_span(source: &str, start: usize, end: usize) -> (usize, usize) {
    if is_keep_chomped_block_scalar(source, start, end) {
        (start, end)
    } else {
        trim_trailing_blank(source, start, end)
    }
}

/// The empty span a value would be written into at an implicit null.
///
/// An absent block-mapping value or empty sequence item has no bytes of its
/// own, so there is nothing to *replace* — but there is somewhere to insert,
/// and the loader already records where: the zero-width leaf sits on the `:`
/// or `-` indicator the value would have followed. The insertion point is the
/// byte after it, which is before any trailing comment on the line, so a value
/// written there lands ahead of the comment rather than behind it.
///
/// `None` when `pos` is not one of those two indicators. A zero-width span can
/// in principle arrive from elsewhere, and inserting at a position this
/// function has not identified would splice into the middle of something.
///
/// A caller writing here must supply the separator itself: the span abuts the
/// indicator, and unlike a replacement span there is no `: ` already in the
/// source. [`fill_in`] is that one byte, so the two writers cannot disagree
/// about it.
pub(super) fn implicit_null_insertion_point(source: &str, pos: usize) -> Option<(usize, usize)> {
    match source.as_bytes().get(pos) {
        Some(b':' | b'-') => Some((pos + 1, pos + 1)),
        _ => None,
    }
}

/// The span the comment API anchors on for `path`: the value's own span,
/// or, when the entry has no value bytes, the point one would be written
/// at.
///
/// An entry written `k:` with nothing after it is an implicit null. It is
/// a real entry with a key token of its own, and `write_span` has resolved
/// it since #310/#311, which is what lets `set_value` fill it in. The
/// comment API never learned the same thing, so a `# todo` sitting beside
/// such an entry was invisible to `comments_at` and unreachable by the
/// mutators.
///
/// Restricted to entries that have a **key**. A `-` with nothing after it
/// is the same shape reached by the other indicator, but neither go-yaml
/// nor ruamel.yaml produces a usable result for it: setting a comment
/// there orphans the existing one onto a line of its own, and removing the
/// item leaves it behind. Nobody has a good answer for the sequence case,
/// so this does not invent one.
// Issue #425.
impl Document {
    pub(in crate::cst) fn comment_anchor_span(&self, path: &str) -> Option<(usize, usize)> {
        if let Some(span) = self.span_at(path) {
            return Some(span);
        }
        // No value bytes. Only a mapping entry qualifies, and only when the
        // indicator is really there to write after.
        let (_, key_end) = self.key_span(path)?;
        let rest = self.source.get(key_end..)?;
        let colon = key_end + rest.find(':')?;
        if is_yaml_blank(&rest[..colon - key_end]) {
            implicit_null_insertion_point(&self.source, colon)
        } else {
            None
        }
    }

    /// The byte a leading comment run is measured upward from: the entry's
    /// own key token when the path names one, and the comment anchor span
    /// otherwise.
    ///
    /// A leading comment decorates the **entry**, so the line it sits above
    /// is the entry's first line, which is the key's. For a scalar, a flow
    /// collection or an implicit null the key and the value share that line
    /// and either would do. For a block collection they do not: the value
    /// starts on the next line, so measuring from it asks about the wrong
    /// line and the run above the key is out of reach.
    ///
    /// A path that names no key, such as a sequence item, keeps the value
    /// span it always used.
    pub(in crate::cst) fn leading_comment_anchor(&self, path: &str) -> Option<usize> {
        if let Some((key_start, _)) = self.key_span(path) {
            return Some(key_start);
        }
        self.comment_anchor_span(path).map(|(start, _)| start)
    }
}

/// A value written at an [`implicit_null_insertion_point`], separated from the
/// indicator it follows.
pub(super) fn fill_in(fragment: &str) -> String {
    format!(" {fragment}")
}

/// The `#` comment that follows `pos` on the same line, if only inline
/// whitespace separates them: `(comment_start, line_end)`, where
/// `line_end` excludes the line break. `pos` is the end of a value span
/// (or an implicit null's insertion point), so a `#` reached this way
/// can only be a comment -- the scanner ended the value before it.
pub(super) fn trailing_comment_span(source: &str, pos: usize) -> Option<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut i = pos;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'#' {
        return None;
    }
    let mut line_end = i;
    while line_end < bytes.len() && !matches!(bytes[line_end], b'\n' | b'\r') {
        line_end += 1;
    }
    Some((i, line_end))
}

/// A scalar's comment, including one written inside a block header.
pub(super) fn growth_comment_span(
    source: &str,
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    if !matches!(source.as_bytes().get(start), Some(b'|' | b'>')) {
        return trailing_comment_span(source, end);
    }
    let header_end = source[start..end]
        .find(['\r', '\n'])
        .map_or(end, |i| start + i);
    source[start..header_end]
        .find('#')
        .map(|i| (start + i, header_end))
}

/// Put `comment` after the header of the block literal `fragment`:
/// `|-\n  a` with `# c` becomes `|- # c\n  a`. A fragment without a
/// line break is not a block literal and is returned unchanged.
pub(super) fn hoist_comment_onto_header(fragment: &str, comment: &str) -> String {
    match fragment.split_once('\n') {
        Some((header, body)) => format!("{header} {comment}\n{body}"),
        None => fragment.to_string(),
    }
}

/// Whether `[start, end)` denotes a keep-chomped block scalar: it begins with
/// a `|` / `>` block indicator carrying a `+` chomping indicator on the header
/// line (`|+`, `>+`, `|+2`, `|2+`). A value span's start is the block
/// indicator itself (the scanner marks it there), and no plain/quoted scalar
/// or collection value begins with a bare `|` / `>`, so this cannot misfire on
/// other node kinds.
pub(super) fn is_keep_chomped_block_scalar(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    // The value span's start may have been widened leftward over an anchor
    // (`&name`) / tag (`!Tag`, `!!str`) property prefix (see `entry_value`), so
    // the block indicator is not necessarily at `start`. Skip those property
    // tokens before inspecting for `|` / `>`, otherwise an anchored/tagged
    // keep-chomped scalar (`key: &anc |+`) is misclassified and its kept
    // trailing blank lines are trimmed.
    let start = skip_value_property_prefix(bytes, start, end);
    if start >= end || (bytes[start] != b'|' && bytes[start] != b'>') {
        return false;
    }
    // A `+` anywhere on the header line (before the first line break) is the
    // keep-chomping indicator.
    for &b in &bytes[start + 1..end] {
        match b {
            b'\n' | b'\r' => return false,
            b'+' => return true,
            _ => {}
        }
    }
    false
}
