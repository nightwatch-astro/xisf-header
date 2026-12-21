// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fixed replays of the parse invariants the fuzz harnesses (tests/fuzz_parse.rs) explore. They
//! draw no random input and live in their own binary so a pull request, which skips the fuzz_parse
//! binary, still runs them.

mod common;

use common::{assert_known_fields, assert_reparse_equal, wrap_container};
use xisf_header::Header;

/// Fixed inputs for the preamble path: none panics, and the valid container parses.
#[test]
fn replay_parse_bytes() {
    let valid =
        wrap_container(r#"<xisf><Image geometry="1:1:1" location="attachment:0:0"/></xisf>"#);
    assert!(Header::parse(&valid).is_ok());
    for bytes in [
        &[][..],
        b"XISF0100",
        b"XISF0100\xff\xff\xff\xff\0\0\0\0",
        b"not a container at all",
        &valid[..valid.len() - 1],
        &valid,
    ] {
        assert_reparse_equal(bytes);
    }
}

/// Fixed XML bodies behind a valid preamble: well-formed ones parse and reparse equal, broken
/// ones are an `Err`.
#[test]
fn replay_parse_xml_body() {
    for xml in [
        r#"<xisf><Image geometry="2:3:1" location="attachment:0:0"><FITSKeyword name="A" value="1" comment="c"/></Image></xisf>"#,
        r#"<xisf><Property id="P:Q" type="String" value="v"/></xisf>"#,
        "<xisf/>",
    ] {
        assert!(Header::parse(&wrap_container(xml)).is_ok(), "{xml}");
        assert_reparse_equal(&wrap_container(xml));
    }
    for xml in ["", "<xisf>", "<xisf><Image></xisf>", "\u{0}\u{1}<<>>&"] {
        assert_reparse_equal(&wrap_container(xml));
    }
}

/// Fixed known-field inputs: integer extremes, XML metacharacters, quotes, and non-printable text.
#[test]
fn replay_parse_known_fields() {
    for (gain, object, comment) in [
        (0, "M31", "Andromeda"),
        (i64::MIN, "", ""),
        (i64::MAX, "a & b < c > d \" e", "x\"&<>y"),
        (-1, "it's", "tab\there\nnewline"),
        (42, " leading and trailing ", "\u{e9}\u{4e2d}~ "),
    ] {
        assert_known_fields(gain, object, comment);
    }
}
