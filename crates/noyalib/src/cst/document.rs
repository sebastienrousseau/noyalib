// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! Public `Document` handle and parse / mutation entry points.

use core::fmt::Write as _;

use crate::cst::builder::{document_boundaries, parse_full};
use crate::cst::emit::{Emit, EmitCtx, emit_key};
use crate::cst::green::{GreenChild, GreenNode};
use crate::cst::syntax::SyntaxKind;
use crate::cst::{YAML_BLANK, is_yaml_blank};
use crate::de::ParserConfig;
use crate::doc_boundary::strip_bom;
use crate::error::{Error, Location, Result};
use crate::parser::ParseConfig;
use crate::path::{QueryPath, QuerySegment, parse_query_path, push_key};
use crate::prelude::*;
use crate::span_context::SpanTree;
use crate::value::{Mapping, Number, Value};

mod edit;
mod entry_spans;
mod grow;
mod insert;
mod insert_entry;
mod insert_value;
mod key_sites;
mod layout;
mod parse;
mod path;
mod push;
mod read;
mod remove;
mod rename;
mod reorder;
mod scalar_style;
mod set;
mod set_value;
mod shape_oracle;
mod site;
mod spans;
mod transaction;
mod validation;

use entry_spans::{MERGE_KEY_SPELLING, entry_line_span, split_line_terminator};
use key_sites::{
    anchored_content_span, decode_key_token, expected_after_insert_entry, expected_after_rename,
    expected_after_swap, first_non_printable, format_key_for_site, item_child_path,
    parse_rename_path, sequence_len_at, token_at_with_parent,
};
use layout::{
    anchor_line_end, column_of_key_at, column_of_preceding_dash, detect_dominant_flow_style,
    detect_dominant_quote_style, detect_indent_unit, document_break, leading_break_for_splice,
    own_line_replacement_column, path_value, respell_breaks, start_of_line,
};
pub(crate) use parse::parse_stream_inner;
use parse::{
    fill_in, growth_comment_span, hoist_comment_onto_header, implicit_null_insertion_point,
    is_keep_chomped_block_scalar, parse_document_inner, trailing_comment_span, trim_trailing_blank,
    trim_value_span, walk_tokens,
};
pub use parse::{
    parse_document, parse_document_with_config, parse_stream, parse_stream_with_config,
};
use rename::entry_key_site;
pub(super) use scalar_style::{
    can_use_block_literal, format_block_literal, format_double_quoted, format_single_quoted,
    is_plain_safe, is_plain_safe_in_flow,
};
use scalar_style::{entry_indent_column, key_column};
use shape_oracle::{
    InsertGrowth, child_path_of, expected_after_insert_item, expected_after_remove,
    first_missing_segment, format_query_prefix, indent_continuation_lines, path_value_mut,
    sequence_parent_path, shape_excluding, typed_value_at,
};
pub(super) use site::format_number;
use site::{
    SiteContext, end_of_line, extend_past_kept_blank_lines, format_string_in_flow,
    format_value_for_site, in_flow_collection, leaf_kind_at, locate_dash_at_or_across_break,
    locate_preceding_dash, sibling_dominant_scalar_kind, skip_line_indent,
};
use spans::{
    AliasHit, Removal, collection_span_trimmed, content_start, flow_member_range,
    is_flow_collection, refuse_collection_over_alias_token, resolve_span, resolve_tree,
    skip_value_property_prefix, span_tree_bounds,
};

use path::{decode_single_quoted, resolve_path_in_green};
pub use transaction::EditSession;

/// A YAML document with byte-faithful source preservation, typed
/// data access, and path-targeted edits.
///
/// `Document` carries three coordinated views of the same input:
/// an immutable green tree that reproduces the source byte-for-byte,
/// a typed [`Value`] for data access, and an internal span tree
/// that maps any [`Value`]-shaped path back to a byte range. Edits
/// flow through [`Document::replace_span`] (the primitive) and
/// [`Document::set`] (the path-shaped wrapper); untouched bytes —
/// indentation, comments, blank lines, sibling entries — are
/// preserved verbatim.
///
/// Every path-taking method reads the grammar described in
/// [`crate::path`]: `server.port`, `items[0].name`, and, for a key the
/// grammar would otherwise read as structure, a bracket-quoted segment
/// such as `labels["app.kubernetes.io/name"]`.
///
/// # Examples
///
/// Read-only round-trip:
///
/// ```
/// use noyalib::cst::parse_document;
///
/// let src = "name: noyalib  # the project\nversion: 0.0.1\n";
/// let doc = parse_document(src).unwrap();
/// assert_eq!(doc.to_string(), src);
/// ```
///
/// Path-targeted edit:
///
/// ```
/// use noyalib::cst::parse_document;
///
/// let mut doc = parse_document("name: foo\nversion: 0.0.1\n").unwrap();
/// doc.set("version", "0.0.2").unwrap();
/// assert_eq!(doc.to_string(), "name: foo\nversion: 0.0.2\n");
/// ```
#[derive(Debug)]
pub struct Document {
    source: Arc<str>,
    green: GreenNode,
    /// Cache for the typed [`Value`] view + path resolver [`SpanTree`].
    /// Initial parsing and validated edits populate it eagerly. Internal
    /// operations may invalidate it, in which case the next typed read
    /// rebuilds both views under this document's parser configuration.
    cache: core::cell::RefCell<Option<(Value, SpanTree)>>,
    /// Outcome of the most recent edit's localised-repair attempt.
    /// `None` for a freshly-parsed document or after a full
    /// re-parse fallback.
    last_repair_scope: core::cell::Cell<Option<RepairScope>>,
    /// The parser configuration this document was opened with.
    /// Every re-parse of the source — the typed-cache refresh behind
    /// [`Document::as_value`], [`Document::validate`], the full
    /// re-parse safety net behind [`Document::replace_span`], and
    /// the value guard on comment edits — runs under the same
    /// limits, so a document that only opens with a relaxed budget
    /// (see [`parse_document_with_config`]) stays readable and
    /// editable after its first edit.
    config: ParseConfig,
}

impl Clone for Document {
    fn clone(&self) -> Self {
        Self {
            source: Arc::clone(&self.source),
            green: self.green.clone(),
            cache: core::cell::RefCell::new(self.cache.borrow().clone()),
            last_repair_scope: core::cell::Cell::new(self.last_repair_scope.get()),
            config: self.config.clone(),
        }
    }
}

/// The scope at which the most recent edit was repaired.
///
/// Smaller scopes are faster — `Scalar` only re-parses the leaf;
/// `Document` is equivalent to a full re-parse. Surfaced via
/// [`Document::last_repair_scope`] for tests and tooling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairScope {
    /// Reserved — scalar-granularity repair is not yet implemented.
    Scalar,
    /// The smallest ancestor that contained the edit was a
    /// `MappingEntry` or `SequenceItem`.
    Entry,
    /// The smallest ancestor that contained the edit was a
    /// `BlockMapping` / `BlockSequence` / flow collection.
    Collection,
    /// Edit fell back to (or escalated to) a full document re-parse.
    Document,
}

/// Deliberate failures, for the tests that verify the rollbacks.
///
/// Every splicing mutator wraps its edit in the same three-part guard:
/// splice, re-parse, compare the loaded value against a snapshot taken
/// before the edit. Each part has a failure arm that restores the
/// snapshot and reports what went wrong — and each of those arms fires
/// only when the *mutator's own* logic has produced something wrong,
/// which is to say never, from outside.
///
/// That left the whole safety net untested: nothing confirmed that a
/// failed splice actually puts the document back. These switches make
/// the two fallible steps fail on demand so the rollback arms can be
/// driven and, more to the point, *checked*.
///
/// Compiled only under `cfg(test)` — the crate's own test target, which
/// the coverage job builds and runs like any other. A consumer's build
/// contains none of it, and neither does the library as an integration
/// test links it. The switches are thread-local and default to off, so
/// a test that does not ask for a failure cannot be given one by a test
/// running beside it.
#[cfg(test)]
pub(crate) mod fault {
    use core::cell::Cell;

    std::thread_local! {
        static FAIL_SPLICE: Cell<bool> = const { Cell::new(false) };
        static FAIL_VALIDATE: Cell<bool> = const { Cell::new(false) };
        static FAIL_ORACLE: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn splice_should_fail() -> bool {
        FAIL_SPLICE.with(Cell::get)
    }

    pub(crate) fn validate_should_fail() -> bool {
        FAIL_VALIDATE.with(Cell::get)
    }

    pub(crate) fn oracle_should_mismatch() -> bool {
        FAIL_ORACLE.with(Cell::get)
    }

    /// Run `f` with [`Document::replace_span`] failing.
    ///
    /// The switch is cleared on the way out even if `f` panics, so one
    /// failing assertion cannot leave the rest of the suite injecting
    /// failures.
    pub(crate) fn while_splicing_fails<R>(f: impl FnOnce() -> R) -> R {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_SPLICE.with(|c| c.set(false));
            }
        }
        FAIL_SPLICE.with(|c| c.set(true));
        let _reset = Reset;
        f()
    }

    /// Run `f` with the post-edit oracle rejecting whatever it is given.
    ///
    /// This is the third of the three guards, and the one that catches a
    /// splice which parses but does not *mean* what was asked for. It
    /// cannot be reached from outside at all: getting there requires the
    /// mutator to have produced a document that re-parses into the wrong
    /// value, which is the bug the guard exists to stop.
    pub(crate) fn while_the_oracle_rejects<R>(f: impl FnOnce() -> R) -> R {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_ORACLE.with(|c| c.set(false));
            }
        }
        FAIL_ORACLE.with(|c| c.set(true));
        let _reset = Reset;
        f()
    }

    /// Run `f` with [`Document::validate`] failing.
    pub(crate) fn while_validation_fails<R>(f: impl FnOnce() -> R) -> R {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_VALIDATE.with(|c| c.set(false));
            }
        }
        FAIL_VALIDATE.with(|c| c.set(true));
        let _reset = Reset;
        f()
    }
}

/// Whether `source` contains a duplicate mapping key.
///
/// Loading a document with duplicate keys succeeds and collapses them,
/// so a value-level comparison cannot tell that one was introduced.
/// Re-reading under a policy that refuses duplicates can.
fn duplicate_keys_present(source: &str, base: &ParseConfig) -> bool {
    let mut config = base.clone();
    config.duplicate_key_policy = crate::parser::InternalDuplicateKeyPolicy::Error;
    crate::parser::parse_exactly_one_value(source, &config).is_err_and(|error| {
        matches!(
            error.kind(),
            crate::ErrorKind::DuplicateKey | crate::ErrorKind::KeyCollision
        )
    })
}

/// Whether the post-edit oracle rejects the edit: the document loaded
/// back differs from the value the mutator said it would produce.
///
/// Every guard compares through this so the rollback arms can be driven
/// in tests; see [`fault::while_the_oracle_rejects`].
pub(crate) fn oracle_rejects(actual: &Value, expected: &Value) -> bool {
    #[cfg(test)]
    if fault::oracle_should_mismatch() {
        return true;
    }
    actual != expected
}

impl fmt::Display for Document {
    /// Re-emit the document. For any input that parses successfully,
    /// the result equals the original bytes verbatim. `Display`
    /// drives `Document::to_string()` via the standard `ToString`
    /// blanket impl.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.green.text(&self.source))
    }
}

#[cfg(test)]
mod absorb_emptied_line_tests;
#[cfg(test)]
mod respell_breaks_tests;
#[cfg(test)]
mod rollback_invariant_tests;
