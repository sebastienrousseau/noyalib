//! Regression test for #552: a non-printable character in a plain or
//! block scalar was located after the scalar (the scanner's cursor),
//! and one in a comment at the comment's start, instead of at the
//! character, as a byte order mark already was.

// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Noyalib. All rights reserved.

fn located(src: &str) -> String {
    let err = noyalib::from_str::<noyalib::Value>(src).expect_err("must be refused");
    let text = err.to_string();
    let at = text.find("line ").expect("error names a line");
    text[at..].split(':').next().unwrap_or_default().to_owned()
}

#[test]
fn c1_control_in_plain_scalar_is_located_at_the_character() {
    assert_eq!(located("a: 1\nb: x\u{80}y\nc: 2\n"), "line 2, column 5");
}

#[test]
fn c1_control_in_last_plain_scalar_is_located_at_the_character() {
    assert_eq!(located("a: 1\nb: x\u{80}y\n"), "line 2, column 5");
}

#[test]
fn byte_order_mark_in_plain_scalar_stays_located_at_the_character() {
    assert_eq!(located("a: 1\nb: x\u{feff}y\nc: 2\n"), "line 2, column 5");
}

#[test]
fn ascii_control_in_plain_scalar_is_located_at_the_character() {
    assert_eq!(located("a: 1\nb: x\u{1}y\nc: 2\n"), "line 2, column 5");
}

#[test]
fn ascii_control_in_crlf_plain_scalar_is_located_at_the_character() {
    assert_eq!(
        located("a: 1\r\nb: x\u{1}y\r\nc: 2\r\n"),
        "line 2, column 5"
    );
}

#[test]
fn c1_control_in_block_scalar_is_located_at_the_character() {
    assert_eq!(
        located("a: 1\nb: |\n  x\u{80}y\nc: 2\n"),
        "line 3, column 4"
    );
}

#[test]
fn c1_control_in_comment_is_located_at_the_character() {
    assert_eq!(located("a: 1\n# x\u{80}y\nc: 2\n"), "line 2, column 4");
}
