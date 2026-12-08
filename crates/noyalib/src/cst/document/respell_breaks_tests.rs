// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

//! `respell_breaks` re-spells a *replacement's* breaks;
//! `indent_continuation_lines` re-spells an *insertion's*. They are
//! the same operation, and the second at indent zero is the first.
//!
//! Pinned as an equivalence rather than implemented as one, so the
//! two halves of #261's rule cannot drift on what re-spelling means
//! while still reading as what each call site is doing.

use super::layout::{document_break, respell_breaks};
use super::shape_oracle::indent_continuation_lines;

#[test]
fn it_is_indent_continuation_lines_at_column_zero() {
    for fragment in [
        "|-\n  one\n  two",
        "one",
        "",
        "\n",
        "a\n\nb",
        "|- # note\n  multi\n  line",
    ] {
        for nl in ["\n", "\r\n"] {
            assert_eq!(
                respell_breaks(fragment, nl),
                indent_continuation_lines(fragment, 0, nl),
                "fragment {fragment:?} with break {nl:?}"
            );
        }
    }
}

#[test]
fn an_lf_document_leaves_the_fragment_alone() {
    assert_eq!(respell_breaks("a\nb", document_break("x: 1\n")), "a\nb");
}

#[test]
fn a_crlf_document_respells_every_break() {
    assert_eq!(
        respell_breaks("a\nb\nc", document_break("x: 1\r\n")),
        "a\r\nb\r\nc"
    );
}

#[test]
fn a_mixed_document_takes_the_default() {
    assert_eq!(
        respell_breaks("a\nb", document_break("x: 1\r\ny: 2\n")),
        "a\nb"
    );
}
