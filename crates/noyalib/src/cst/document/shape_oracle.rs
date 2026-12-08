// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! The shape oracle that guards inserts, and its path helpers.

use super::*;

/// The typed value with `item` inserted at `index` of the sequence at
/// `seq_path` — the integrity oracle for
/// [`Document::push_back_value`] and
/// [`Document::insert_after_value`].
pub(super) fn expected_after_insert_item(
    value: &Value,
    seq_path: &str,
    index: usize,
    item: &Value,
) -> Result<Value> {
    let mut expected = value.clone();
    let cur = if seq_path.is_empty() {
        &mut expected
    } else {
        path_value_mut(&mut expected, &parse_query_path(seq_path))
            .ok_or_else(|| Error::Parse(format!("path not found: {seq_path}")))?
    };
    let Value::Sequence(seq) = cur else {
        return Err(Error::Parse(format!(
            "`{seq_path}` does not address a sequence"
        )));
    };
    if index > seq.len() {
        return Err(Error::Parse(format!(
            "index {index} is past the end of the sequence at `{seq_path}` (length {})",
            seq.len()
        )));
    }
    seq.insert(index, item.clone());
    Ok(expected)
}

/// Mutable analogue of [`path_value`], resolving pre-parsed segments
/// against a `Value` tree.
pub(super) fn path_value_mut<'a>(
    value: &'a mut Value,
    segments: &[QuerySegment],
) -> Option<&'a mut Value> {
    let mut cur = value;
    for seg in segments {
        cur = match (seg, cur) {
            (QuerySegment::Key(k), Value::Mapping(m)) => m.get_mut(k)?,
            (QuerySegment::Index(i), Value::Sequence(seq)) => seq.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// The sequence path an item path addresses, i.e. `items[2]` →
/// `items`, `[0]` → `` (the root sequence).
pub(super) fn sequence_parent_path(item_path: &str) -> String {
    match item_path.rfind('[') {
        Some(i) => item_path[..i].to_owned(),
        None => item_path.to_owned(),
    }
}

/// Re-indent every line of `fragment` after the first to `indent`
/// spaces, leaving the first line alone because the splice template
/// has already placed it (after a `- ` indicator or a `key: `).
///
/// Blank lines stay blank — trailing whitespace on an empty line is
/// noise the emitters never introduce deliberately.
pub(super) fn indent_continuation_lines(fragment: &str, indent: usize, nl: &str) -> String {
    if !fragment.contains('\n') {
        return fragment.to_owned();
    }
    let pad = " ".repeat(indent);
    let mut out = String::with_capacity(fragment.len() + indent * 4);
    for (i, line) in fragment.split('\n').enumerate() {
        if i > 0 {
            // An emission is always `\n`-separated; the breaks it grows
            // when spliced take the document's spelling instead.
            out.push_str(nl);
            if !line.is_empty() {
                out.push_str(&pad);
            }
        }
        out.push_str(line);
    }
    out
}

/// The typed value with the entry at `segments` removed — the integrity
/// oracle for the multi-line `remove` path.
/// A structural fingerprint of `value` with the subtree at `segments`
/// elided.
///
/// Compares *shape* — which keys exist, how long sequences are — and
/// deliberately not scalar contents. That distinction is the whole
/// point:
///
/// - a fragment smuggling `\nc: 3` into the source **adds a key**, which
///   changes the shape and is refused;
/// - editing an anchored value **changes scalars** at existing paths
///   when its aliases are re-read, which leaves the shape identical and
///   is allowed. That is a documented feature, and an earlier
///   value-comparing version of this oracle wrongly rejected it.
impl Document {
    /// Run `edit`, then require the document's shape outside
    /// `container_path` to be unchanged.
    ///
    /// The inserters legitimately change the shape *of the container
    /// they insert into* — that is their job — so the container's
    /// subtree is elided and everything else must match. Without this a
    /// fragment containing a newline escapes:
    ///
    /// ```text
    /// push_back("s", "v\nqq: 7")  on  "s:\n  - 1\nz: 9\n"
    /// ```
    ///
    /// appended `- v` to the sequence *and* gave the document a
    /// top-level `qq`, returning `Ok`, because the result is valid
    /// YAML.
    pub(super) fn guarded_insert<F>(
        &mut self,
        container_path: &str,
        what: &str,
        growth: InsertGrowth<'_>,
        edit: F,
    ) -> Result<()>
    where
        F: FnOnce(&mut Self) -> Result<()>,
    {
        self.ensure_cache();
        let segments = parse_query_path(container_path);
        let (before_shape, before_container) = {
            let cache = self.cache.borrow();
            let (value, _) = cache.as_ref().expect("ensure_cache populated");
            let container = if container_path.is_empty() {
                Some(value)
            } else {
                path_value(value, container_path)
            };
            let before = container.and_then(|c| match (&growth, c) {
                (InsertGrowth::SeqPlusOne, Value::Sequence(s)) => {
                    Some(ContainerBefore::Seq(s.len()))
                }
                (InsertGrowth::MapEntry(_), Value::Mapping(m)) => Some(ContainerBefore::Map(
                    m.keys().map(|k| k.as_str().to_owned()).collect(),
                )),
                _ => None,
            });
            (shape_excluding(value, &segments), before)
        };

        let snapshot = self.clone();
        if let Err(error) = edit(self) {
            *self = snapshot;
            return Err(error);
        }

        // The splice is document-valid by contract. Parse under the
        // document's configuration for the independent shape oracle.
        let after_value = match crate::parser::parse_exactly_one_value(&self.source, &self.config) {
            Ok(value) => value,
            Err(error) => {
                *self = snapshot;
                return Err(error);
            }
        };
        if shape_excluding(&after_value, &segments) != before_shape {
            *self = snapshot;
            return Err(Error::Parse(format!(
                "{what}: the fragment added or removed entries outside \
                 `{container_path}` — the document was left unchanged. Use \
                 the `_value` variant to write a value without splicing YAML."
            )));
        }
        // The shape above elides the container — changing it is the
        // insert's job — so pin that change to exactly the one entry
        // asked for. Without this the smuggling moves *inside*:
        //
        //     push_back("s", "v\n  - w")
        //
        // kept every byte at the container's indent and appended two
        // items at `Ok`.
        if let Some(before) = before_container {
            let after_container = if container_path.is_empty() {
                Some(&after_value)
            } else {
                path_value(&after_value, container_path)
            };
            let grown_exactly = match (&growth, &before, after_container) {
                (InsertGrowth::SeqPlusOne, ContainerBefore::Seq(n), Some(Value::Sequence(s))) => {
                    s.len() == n + 1
                }
                (
                    InsertGrowth::MapEntry(key),
                    ContainerBefore::Map(keys),
                    Some(Value::Mapping(m)),
                ) => {
                    // Expected: the pre-edit keys plus `key`.
                    // Already-present covers the `<<`-override insert,
                    // which replaces an inherited value without
                    // growing the typed view. Order-insensitive: where
                    // a merge places its inherited keys is the
                    // loader's business, not this oracle's.
                    let mut expected: Vec<&str> = keys.iter().map(String::as_str).collect();
                    if !expected.contains(key) {
                        expected.push(key);
                    }
                    let mut after: Vec<&str> = m.keys().map(|k| k.as_str()).collect();
                    expected.sort_unstable();
                    after.sort_unstable();
                    expected == after
                }
                _ => false,
            };
            if !grown_exactly {
                *self = snapshot;
                return Err(Error::Parse(format!(
                    "{what}: the fragment changed `{container_path}` beyond the single \
                     entry asked for — the document was left unchanged. Use the \
                     `_value` variant to write a value without splicing YAML."
                )));
            }
        }
        Ok(())
    }
}

/// What one insert may do to its container — the growth half of
/// [`Document::guarded_insert`]'s oracle.
pub(super) enum InsertGrowth<'a> {
    /// The container sequence must end up exactly one item longer.
    SeqPlusOne,
    /// The container mapping's keys must become exactly the pre-edit
    /// keys plus this one.
    MapEntry(&'a str),
}

/// The container's pre-edit fingerprint for [`InsertGrowth`].
pub(super) enum ContainerBefore {
    Seq(usize),
    Map(Vec<String>),
}

pub(super) fn shape_excluding(value: &Value, segments: &[QuerySegment]) -> String {
    fn walk(v: &Value, skip: &[QuerySegment], out: &mut String) {
        // Reaching the elided path contributes a fixed marker, so the
        // target may change freely — including scalar to mapping.
        if skip.is_empty() {
            out.push_str("<target>");
            return;
        }
        match v {
            Value::Mapping(m) => {
                out.push('{');
                for (k, val) in m {
                    out.push_str(k.as_str());
                    out.push(':');
                    // On the path: recurse with the remaining segments, so
                    // the elided target contributes its marker. Off it:
                    // render the whole subtree, so a change anywhere
                    // inside a sibling shows up in the fingerprint.
                    //
                    // This used to compute `next` first — `&skip[1..]` on a
                    // match, `&[]` otherwise — and branch on
                    // `next.len() < skip.len()`. That is true in *both*
                    // cases (`skip` is never empty here; `walk` returns
                    // early when it is), so `walk_all` was dead and every
                    // sibling collapsed to the `<target>` marker. The
                    // fingerprint then recorded only the top-level key
                    // names, not the shapes under them.
                    match skip.first() {
                        Some(QuerySegment::Key(sk)) if sk.as_str() == k.as_str() => {
                            walk(val, &skip[1..], out);
                        }
                        _ => walk_all(val, out),
                    }
                    out.push(',');
                }
                out.push('}');
            }
            Value::Sequence(s) => {
                out.push('[');
                for (i, val) in s.iter().enumerate() {
                    match skip.first() {
                        Some(QuerySegment::Index(si)) if *si == i => {
                            walk(val, &skip[1..], out);
                        }
                        _ => walk_all(val, out),
                    }
                    out.push(',');
                }
                out.push(']');
            }
            _ => out.push('_'),
        }
    }

    /// Shape of a subtree with nothing elided.
    fn walk_all(v: &Value, out: &mut String) {
        match v {
            Value::Mapping(m) => {
                out.push('{');
                for (k, val) in m {
                    out.push_str(k.as_str());
                    out.push(':');
                    walk_all(val, out);
                    out.push(',');
                }
                out.push('}');
            }
            Value::Sequence(s) => {
                out.push('[');
                for val in s {
                    walk_all(val, out);
                    out.push(',');
                }
                out.push(']');
            }
            _ => out.push('_'),
        }
    }

    let mut out = String::new();
    walk(value, segments, &mut out);
    out
}

/// The typed value at `segments`, walking mappings by key and sequences
/// by index. `None` when the path does not resolve. Read-only sibling of
/// [`expected_after_remove`]'s navigation loop; used by `set_value`'s
/// no-op short-circuit.
pub(super) fn typed_value_at<'v>(value: &'v Value, segments: &[QuerySegment]) -> Option<&'v Value> {
    let mut cur = value;
    for seg in segments {
        cur = match (seg, cur) {
            (QuerySegment::Key(k), Value::Mapping(m)) => m.get(k)?,
            (QuerySegment::Index(i), Value::Sequence(seq)) => seq.get(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

pub(super) fn expected_after_remove(value: &Value, segments: &[QuerySegment]) -> Result<Value> {
    let (last, parents) = segments
        .split_last()
        .ok_or_else(|| Error::Parse("remove requires a non-empty path".into()))?;
    let mut expected = value.clone();
    let mut cur = &mut expected;
    for seg in parents {
        cur = match (seg, cur) {
            (QuerySegment::Key(k), Value::Mapping(m)) => m
                .get_mut(k)
                .ok_or_else(|| Error::Parse(format!("path not found: missing key {k:?}")))?,
            (QuerySegment::Index(i), Value::Sequence(seq)) => seq
                .get_mut(*i)
                .ok_or_else(|| Error::Parse(format!("path not found: index {i} out of bounds")))?,
            _ => return Err(Error::Parse("path not found".into())),
        };
    }
    match (last, cur) {
        (QuerySegment::Key(k), Value::Mapping(m)) => {
            let mut rebuilt = Mapping::with_capacity(m.len().saturating_sub(1));
            for (mk, mv) in m.iter() {
                if mk != k {
                    let _ = rebuilt.insert(mk.clone(), mv.clone());
                }
            }
            *m = rebuilt;
            Ok(expected)
        }
        (QuerySegment::Index(i), Value::Sequence(seq)) => {
            if *i >= seq.len() {
                return Err(Error::Parse(format!(
                    "path not found: index {i} out of bounds"
                )));
            }
            let _ = seq.remove(*i);
            Ok(expected)
        }
        _ => Err(Error::Parse("path not found".into())),
    }
}

/// Index of the first `segments` entry with no existing node under
/// `root`, walking the typed view. `segments.len()` means the whole
/// path resolves. An existing segment whose value cannot be descended
/// through — a scalar, a null (other than the empty document root), a
/// sequence where a key is asked for — is an error naming it, so
/// [`Document::set_path`] refuses before touching a byte (#327).
pub(super) fn first_missing_segment(
    root: &Value,
    segments: &[QuerySegment],
    path: &str,
) -> Result<usize> {
    let mut cursor = root;
    for (i, segment) in segments.iter().enumerate() {
        match segment {
            QuerySegment::Key(key) => match cursor {
                Value::Mapping(map) => match map.get(key.as_str()) {
                    Some(child) => cursor = child,
                    None => return Ok(i),
                },
                // The null *document* has no bytes claiming the root is
                // null; everything is missing. An explicit `null` is
                // told apart later, by the pre-edit candidate check.
                Value::Null if i == 0 => return Ok(0),
                Value::Null => {
                    return Err(Error::Parse(format!(
                        "set_path: `{}` resolves to a null value — filling an implicit \
                         null with a new mapping is a fragment edit for now; splice it \
                         with `set` (`{path}` was not written)",
                        format_query_prefix(&segments[..i]),
                    )));
                }
                _ => {
                    return Err(Error::Parse(format!(
                        "set_path: `{}` resolves to a non-mapping, so `{path}` cannot \
                         descend through it; the document was left unchanged",
                        format_query_prefix(&segments[..i]),
                    )));
                }
            },
            QuerySegment::Index(index) => match cursor {
                Value::Sequence(seq) => match seq.get(*index) {
                    Some(child) => cursor = child,
                    None => return Ok(i),
                },
                _ => {
                    return Err(Error::Parse(format!(
                        "set_path: `{}` resolves to a non-sequence, so `{path}` cannot \
                         index into it; the document was left unchanged",
                        format_query_prefix(&segments[..i]),
                    )));
                }
            },
            QuerySegment::Wildcard | QuerySegment::RecursiveDescent => {
                return Err(Error::Parse(format!(
                    "set_path: `{path}` contains a wildcard or recursive-descent segment, \
                     which does not address a single entry"
                )));
            }
        }
    }
    Ok(segments.len())
}

/// Render `segments` back into the path syntax (`a.b[2].c`,
/// `a["x.y"]`) so an ancestor prefix can be handed to the existing
/// path-addressed mutators. A key the grammar would read as structure
/// is re-spelled as the quoted segment it was parsed from.
pub(super) fn format_query_prefix(segments: &[QuerySegment]) -> String {
    let mut out = String::new();
    for segment in segments {
        match segment {
            QuerySegment::Key(key) => push_key(&mut out, key),
            QuerySegment::Index(index) => {
                let _ = write!(out, "[{index}]");
            }
            QuerySegment::Wildcard | QuerySegment::RecursiveDescent => {}
        }
    }
    out
}

/// Address the entry `key` of the mapping at `mapping_path`, in the
/// spelling the path grammar reads back as that key.
pub(super) fn child_path_of(mapping_path: &str, key: &str) -> String {
    let mut path = mapping_path.to_owned();
    push_key(&mut path, key);
    path
}
