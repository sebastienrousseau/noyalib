// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! The byte ranges a mapping entry or sequence item owns.

use super::{
    Error, QuerySegment, Removal, Result, SpanTree, Value, YAML_BLANK, collection_span_trimmed,
    end_of_line, entry_indent_column, flow_member_range, format, is_flow_collection,
    is_keep_chomped_block_scalar, locate_dash_at_or_across_break, locate_preceding_dash,
    skip_line_indent, span_tree_bounds, start_of_line, strip_bom,
};

/// The span to replace when a collection's **last** entry is removed,
/// plus the indentation the replacement must re-emit.
///
/// Two things the collection's own span does not give us:
///
/// * **The head-comment run.** A collection starts at its first entry's
///   *content*, which is below any comment describing that entry. The
///   `Removal::Line` path owns that run via `absorb_head_comments`, so
///   without this the same comment on the same entry was taken when the
///   entry had a sibling and stranded when it did not — left describing
///   an empty collection (#280). The typed oracle cannot catch it: a
///   comment is not in the typed value.
/// * **The indentation.** Starting the splice at the head of the comment
///   run puts the entry's own leading whitespace inside the replaced
///   range, so it has to be written back or `a:` loses its value.
///
/// A comment detached by a blank line, or at a different column, is not
/// the entry's — `absorb_head_comments` already stops at both.
///
/// `parent_key` is the byte offset of the key this collection is the value
/// of, when it has one. It decides the indentation: a block collection may
/// share its key's column, but the `{}` / `[]` that replaces it may not.
pub(super) fn sole_entry_range(
    source: &str,
    coll_start: usize,
    coll_end: usize,
    parent_key: Option<usize>,
) -> (usize, usize, usize) {
    let (start, end) = collection_span_trimmed(source, coll_start, coll_end);

    // Flow collections sit inline — `a: {x: 1}` starts at the `{`, part
    // way along a line whose earlier bytes belong to the *key*. There is
    // no head-comment run above such an entry to own, and the bytes
    // before `{` are not indentation to re-emit: treating them as such
    // would rewrite `a: {x: 1}` as `   {}` and lose the key.
    if is_flow_collection(source, coll_start) {
        return (start, end, 0);
    }

    let line_start = start_of_line(source, coll_start);
    let own_indent = coll_start - line_start;

    // A block sequence is allowed to sit at its key's own column — `on:` /
    // `- push`, the GitHub Actions and Ansible idiom. What replaces it is
    // not: `{}` / `[]` is a block *mapping value*, and one that shares its
    // key's column does not re-parse as that key's value. So the entry's
    // own indent is the right answer only when it already clears the key.
    //
    // The comment run is still absorbed at the entry's own column, which is
    // where those comment lines actually sit.
    let indent = match parent_key.map(|key| column_of(source, key)) {
        Some(key_column) if own_indent <= key_column => key_column + 2,
        _ => own_indent,
    };
    (
        absorb_head_comments(source, line_start, own_indent),
        end,
        indent,
    )
}

/// The column a byte offset sits in, with a leading BOM discounted.
///
/// A BOM is zero-width, so `on:` after one is in column 0, not column 3 —
/// counting its bytes toward the column is the mistake #123 fixed in the
/// scanner, and the same one is available here. Everything else that can
/// precede a key on its line (indent spaces, `- `, `? `) is one byte per
/// column, so the subtraction is exact.
pub(super) fn column_of(source: &str, offset: usize) -> usize {
    let line_start = start_of_line(source, offset);
    let bom = if line_start == 0 {
        strip_bom(source.as_bytes())
    } else {
        0
    };
    offset.saturating_sub(line_start + bom)
}

/// The refusal for a `remove` path segment that names a key the mapping
/// received through a `<<` merge key. Such a key is in the loaded
/// `Value` but has no entry of its own in this mapping's source, so
/// indexing the span-entry list by its position would run past the end
/// (issue #334).
pub(super) fn merge_provided_key(k: &str) -> Error {
    Error::Parse(format!(
        "remove: key {k:?} was produced by a `<<` merge key and has no entry \
         of its own to remove in this mapping — remove it at the anchor's \
         definition, or override it here explicitly"
    ))
}

pub(super) fn entry_line_span(
    value: &Value,
    span_tree: &SpanTree,
    source: &str,
    segments: &[QuerySegment],
    parent_key: Option<usize>,
) -> Result<Removal> {
    if segments.is_empty() {
        return Err(Error::Parse(
            "remove requires a non-empty path (cannot remove the document root)".into(),
        ));
    }

    let (head, tail) = segments
        .split_first()
        .ok_or_else(|| Error::Parse("path not found".into()))?;

    // Recurse into nested mappings / sequences until the segment list
    // identifies the *parent* of the entry to remove.
    if !tail.is_empty() {
        // The key descended through is the parent key of everything below
        // it — which is what the sole-entry arm needs to know how deep an
        // empty collection has to sit. A sequence item is not a key, so
        // descending through one clears it.
        let (child_value, child_tree, child_key) = match (head, value, span_tree) {
            (QuerySegment::Key(k), Value::Mapping(m), SpanTree::Mapping { entries, .. }) => {
                let pos = m
                    .iter()
                    .position(|(mk, _)| mk == k)
                    .ok_or_else(|| Error::Parse(format!("path not found: missing key {k:?}")))?;
                // Keys past the span-entry list were provided by a `<<`
                // merge key: they exist in the loaded mapping but own no
                // bytes here, so there is nothing to descend into.
                let ((key_start, _), child_tree) =
                    entries.get(pos).ok_or_else(|| merge_provided_key(k))?;
                (
                    m.iter().nth(pos).map(|(_, v)| v).expect("pos in range"),
                    child_tree,
                    Some(*key_start),
                )
            }
            (QuerySegment::Index(i), Value::Sequence(seq), SpanTree::Sequence { items, .. }) => (
                seq.get(*i).ok_or_else(|| {
                    Error::Parse(format!("path not found: index {i} out of bounds"))
                })?,
                items.get(*i).ok_or_else(|| {
                    Error::Parse(format!("path not found: index {i} out of bounds"))
                })?,
                None,
            ),
            _ => return Err(Error::Parse("path not found".into())),
        };
        return entry_line_span(child_value, child_tree, source, tail, child_key);
    }

    // Final segment — locate this entry's key / dash and value.
    match (head, value, span_tree) {
        (
            QuerySegment::Key(k),
            Value::Mapping(m),
            SpanTree::Mapping {
                start: coll_start,
                end: coll_end,
                entries,
            },
        ) => {
            let pos = m
                .iter()
                .position(|(mk, _)| mk == k)
                .ok_or_else(|| Error::Parse(format!("path not found: missing key {k:?}")))?;
            // The loaded mapping lists merge-provided keys after the
            // explicit ones, and the span tree holds only the explicit
            // entries, so a position past the entry list is a key that
            // `<<` supplied. It owns no bytes in this mapping: refuse
            // before the sole-entry arm below, which would otherwise
            // read a merge-only mapping as "one entry" and replace the
            // `<<` line itself with `{}`.
            let ((key_start, _key_end), child_tree) =
                entries.get(pos).ok_or_else(|| merge_provided_key(k))?;
            // The sole key of a mapping that shares its line with a
            // sequence `-` indicator (`- name: x`): the mapping's bytes
            // are exactly the entry's own, and the item must stay, so
            // the entry is replaced with `{}` in place instead of
            // splicing whole lines (#336).
            if m.len() <= 1
                && !is_flow_collection(source, *coll_start)
                && let Some(((key_start, _), entry_tree)) = entries.first()
                && locate_preceding_dash(source, *key_start).is_some()
            {
                let (vs, rve) = span_tree_bounds(entry_tree);
                let end = owned_value_end(source, vs, rve);
                return Ok(Removal::SoleEntry {
                    start: *key_start,
                    end,
                    empty: "{}",
                    indent: 0,
                });
            }
            // Last entry: the collection itself becomes `{}`. Deleting the
            // bytes would leave a dangling `a:` that re-parses as null.
            if m.len() <= 1 {
                let (start, end, indent) =
                    sole_entry_range(source, *coll_start, *coll_end, parent_key);
                return Ok(Removal::SoleEntry {
                    start,
                    end,
                    empty: "{}",
                    indent,
                });
            }
            // An alias value resolves *through* to its anchor, so the
            // resolved span belongs to the anchor's bytes on some other
            // line. The entry's own value byte is the `*name` token, whose
            // span the alias node records; removing the entry through it
            // deletes the reference and nothing of the anchor's. (Before
            // the token span was recorded, the arithmetic here silently
            // degenerated: for `a: &x 1` / `b: *x` the resolved span (6,7)
            // sat *before* the key at 8, `owned_entry_range` produced an
            // empty range, and the splice removed nothing while returning
            // `Ok`. Found by the `fuzz_editors` shrink invariant.)
            let (value_start, raw_value_end) = match child_tree {
                SpanTree::Alias { at, .. } => *at,
                _ => span_tree_bounds(child_tree),
            };
            if is_flow_collection(source, *coll_start) {
                let member_end = owned_value_end(source, value_start, raw_value_end);
                let (s, e) = flow_member_range(source, *key_start, member_end);
                return Ok(Removal::FlowMember { start: s, end: e });
            }
            // A mapping that is a sequence item carries its first key on
            // the `- ` indicator's line. Deleting that entry's whole line
            // would take the indicator -- and so the item -- with it (the
            // splice failed re-parse or the integrity check before, #336).
            // Instead only the entry's own bytes go, through its owned
            // range plus the following sibling's indentation, so the next
            // key moves up beside the indicator.
            if locate_preceding_dash(source, *key_start).is_some() {
                let (_, end, _) = owned_entry_range(source, *key_start, value_start, raw_value_end);
                return Ok(Removal::SpanWithinLine {
                    start: *key_start,
                    end: skip_line_indent(source, end),
                });
            }
            let (start, end, multiline) =
                owned_entry_range(source, *key_start, value_start, raw_value_end);
            Ok(Removal::Line {
                start,
                end,
                multiline,
            })
        }
        (
            QuerySegment::Index(i),
            Value::Sequence(seq),
            SpanTree::Sequence {
                start: coll_start,
                end: coll_end,
                items,
            },
        ) => {
            if *i >= seq.len() {
                return Err(Error::Parse(format!(
                    "path not found: index {i} out of bounds"
                )));
            }
            if seq.len() <= 1 {
                let (start, end, indent) =
                    sole_entry_range(source, *coll_start, *coll_end, parent_key);
                return Ok(Removal::SoleEntry {
                    start,
                    end,
                    empty: "[]",
                    indent,
                });
            }
            let item_tree = items
                .get(*i)
                .ok_or_else(|| Error::Parse(format!("path not found: index {i} out of bounds")))?;
            // As for a mapping entry above: the item's own value byte is
            // the `*name` token, and removing the item through it deletes
            // the reference, never the anchor's bytes.
            let (value_start, raw_value_end) = match item_tree {
                SpanTree::Alias { at, .. } => *at,
                _ => span_tree_bounds(item_tree),
            };
            if is_flow_collection(source, *coll_start) {
                // No `-` indicator in flow style; the item's own span is
                // the member.
                let member_end = owned_value_end(source, value_start, raw_value_end);
                let (s, e) = flow_member_range(source, value_start, member_end);
                return Ok(Removal::FlowMember { start: s, end: e });
            }
            // The `-` indicator sits before the value on the same line,
            // separated by inline whitespace. Walk backward to find it.
            // An implicit-null item owns no bytes and its empty span sits
            // past the line break, so the walk may cross one (#336).
            let dash_pos = locate_preceding_dash(source, value_start)
                .or_else(|| {
                    (value_start == raw_value_end)
                        .then(|| locate_dash_at_or_across_break(source, value_start))
                        .flatten()
                })
                .ok_or_else(|| {
                    Error::Parse(
                        "remove: could not locate '-' indicator preceding sequence item".into(),
                    )
                })?;
            // A sequence nested in a sequence shares its first item's
            // line with the enclosing dash (`- - a`). As for a mapping's
            // first key above, only the item's own bytes go (#336).
            if locate_preceding_dash(source, dash_pos).is_some() {
                let (_, end, _) = owned_entry_range(source, dash_pos, value_start, raw_value_end);
                return Ok(Removal::SpanWithinLine {
                    start: dash_pos,
                    end: skip_line_indent(source, end),
                });
            }
            let (start, end, multiline) =
                owned_entry_range(source, dash_pos, value_start, raw_value_end);
            Ok(Removal::Line {
                start,
                end,
                multiline,
            })
        }
        _ => Err(Error::Parse("path not found".into())),
    }
}

/// The whole-line source range an entry owns, plus whether that range
/// spans more than one line (which selects `remove`'s guarded path).
///
/// `entry_start` points at the entry's key (mapping) or `-` indicator
/// (sequence); `value_start..raw_value_end` is its value's span as the
/// span tree reports it.
///
/// An entry owns more than the bytes of its key and value:
///
/// - the contiguous run of full-line comments directly above it, at its
///   own indentation — its *head comment*. Leaving those behind does not
///   merely litter: the comment silently becomes documentation for the
///   *next* entry. A blank line detaches the run, so a document header
///   set off by one is not swept up with the first entry.
/// - a keep-chomped (`|+` / `>+`) block scalar's kept trailing blank
///   lines, which are value content rather than separation. Leaving them
///   behind strands blank lines the removed entry brought with it.
///
/// It does **not** own comment lines that follow its last content line.
/// Those lie outside the value span — [`Document::span_at`](super::Document::span_at) already
/// excludes them — and conventionally document whatever comes next, so
/// removing them would delete something the caller did not address. A
/// comment *interleaved* inside a multi-line value is inside the span and
/// goes with the entry.
pub(super) fn owned_entry_range(
    source: &str,
    entry_start: usize,
    value_start: usize,
    raw_value_end: usize,
) -> (usize, usize, bool) {
    let bytes = source.as_bytes();
    let value_end = owned_value_end(source, value_start, raw_value_end);

    // Extend through the line break holding the value's last content byte
    // — unless `value_end` already sits on a line boundary, which happens
    // only for a keep-chomped scalar whose kept blank lines end there.
    // Extending then would swallow the following entry's first line.
    let end = if value_end > entry_start
        && (bytes[value_end - 1] == b'\n'
            || (bytes[value_end - 1] == b'\r' && bytes.get(value_end) != Some(&b'\n')))
    {
        value_end
    } else {
        end_of_line(source, value_end)
    };

    let first_line_start = start_of_line(source, entry_start);
    let indent = entry_indent_column(source, entry_start);
    let start = absorb_head_comments(source, first_line_start, indent);

    // The single-line fast path in `remove` stays available only for a
    // range that really is one line: an absorbed head comment or a kept
    // blank line makes the splice multi-line and sends it through the
    // re-parse guard.
    let (body, _) = split_line_terminator(&source[start..end]);
    let multiline = body.contains(['\r', '\n']);
    (start, end, multiline)
}

/// Where an entry's value ends for the purposes of
/// [`owned_entry_range`]: the span tree's raw end walked back over
/// separator whitespace and over any comment-only lines beyond the
/// value's last content line.
///
/// A keep-chomped block scalar is returned untouched — its trailing line
/// breaks are content, and trimming them would strand them in the
/// document after the entry is removed.
pub(super) fn owned_value_end(source: &str, value_start: usize, raw_value_end: usize) -> usize {
    if is_keep_chomped_block_scalar(source, value_start, raw_value_end) {
        return raw_value_end;
    }
    let bytes = source.as_bytes();
    let mut end = raw_value_end;
    loop {
        while end > value_start && matches!(bytes[end - 1], b' ' | b'\t' | b'\n' | b'\r') {
            end -= 1;
        }
        // `end` now sits just past a line's last content byte. If that
        // line holds nothing but a comment, it is trailing trivia rather
        // than value content; drop it and look at the line above. The
        // `line_start > value_start` guard keeps the walk from reaching
        // into the entry's own first line.
        let line_start = start_of_line(source, end);
        if line_start <= value_start
            || !source[line_start..end]
                .trim_start_matches(YAML_BLANK)
                .starts_with('#')
        {
            return end;
        }
        end = line_start;
    }
}

/// Split a whole-line range into its content and the line break that
/// ends it, if any.
///
/// Used by [`Document::swap_items`](super::Document::swap_items), which exchanges the two bodies but
/// leaves each terminator where it is. The final entry of a document may
/// carry none — `- a\n- b` — and moving the breaks with the bodies would
/// splice that into the single line `- b- a`.
pub(super) fn split_line_terminator(text: &str) -> (&str, &str) {
    if let Some(body) = text.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = text.strip_suffix('\n') {
        (body, "\n")
    } else if let Some(body) = text.strip_suffix('\r') {
        (body, "\r")
    } else {
        (text, "")
    }
}

/// Walk `start` up over the contiguous run of full-line comments directly
/// above an entry, each beginning at column `indent`.
///
/// Stops at a blank line, a non-comment line, or a comment at a different
/// column — so a comment detached by a blank line stays put, and so does
/// one belonging to an enclosing or nested level.
pub(super) fn absorb_head_comments(source: &str, mut start: usize, indent: usize) -> usize {
    while start > 0 {
        // `start` is always 0 or one past a `\n`, so the preceding line is
        // `[prev_line_start, start - 1)` with the break excluded.
        let prev_line_start = start_of_line(source, start - 1);
        let line = source[prev_line_start..start - 1].trim_end_matches('\r');
        let content = line.trim_start_matches([' ', '\t']);
        if !content.starts_with('#') || line.len() - content.len() != indent {
            break;
        }
        start = prev_line_start;
    }
    start
}

// ── Key-site resolution (used by `rename_key`) ──────────────────────

/// The YAML merge key. Spelled out here because `rename_key` refuses
/// it as a *new* key name: the loader matches the decoded string, so
/// quoting cannot demote a `<<` key back to an ordinary one.
pub(super) const MERGE_KEY_SPELLING: &str = "<<";
