// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fuzz harnesses. `cargo test` replays fixed inputs and never draws random ones: Bolero seeds its
//! random runs from the OS, so the `check!` harnesses run zero random iterations on a PR. Explore
//! with `cargo bolero test fuzz_parse`, or with `BOLERO_RANDOM_ITERATIONS=<n> cargo test` (stress
//! only, never on PRs).

mod common;

use common::wrap_container;
use xisf_header::{Header, StructuralHints};

/// Invariant: whatever bytes `parse` accepts re-serialize to a container that parses back to an
/// equal header. Rejected input is an `Err`, never a panic.
fn assert_reparse_equal(bytes: &[u8]) {
    if let Ok(header) = Header::parse(bytes) {
        assert_reparse_equals(&header);
    }
}

fn assert_reparse_equals(header: &Header) {
    let out = header.to_header_bytes(&StructuralHints::default());
    assert_eq!(&Header::parse(&out).unwrap(), header);
}

/// Keep printable ASCII (attribute-value normalization folds other whitespace) and XML-escape it.
fn attribute_text(raw: &str) -> String {
    raw.chars()
        .filter(|c| (' '..='~').contains(c))
        .flat_map(|c| match c {
            '&' => "&amp;".chars().collect::<Vec<_>>(),
            '<' => "&lt;".chars().collect(),
            '>' => "&gt;".chars().collect(),
            '"' => "&quot;".chars().collect(),
            _ => vec![c],
        })
        .collect()
}

fn assert_known_fields(gain: i64, object: &str, comment: &str) {
    let object_xml = attribute_text(object);
    let comment_xml = attribute_text(comment);
    let xml = format!(
        r#"<xisf><Image geometry="1:1:1" location="attachment:0:0">
        <FITSKeyword name="GAIN" value="{gain}" comment="{comment_xml}"/>
        <FITSKeyword name="OBJECT" value="'{object_xml}'" comment=""/>
        <Property id="Fuzz:Object" type="String" value="{object_xml}"/>
        </Image></xisf>"#
    );
    let header = Header::parse(&wrap_container(&xml)).unwrap();

    let printable = |s: &str| {
        s.chars()
            .filter(|c| (' '..='~').contains(c))
            .collect::<String>()
    };
    assert_eq!(header.get_i64("GAIN").unwrap(), Some(gain));
    assert_eq!(header.keywords()[0].comment, printable(comment));
    assert_eq!(
        header.get_str("OBJECT").unwrap(),
        Some(printable(object).as_str())
    );
    assert_eq!(
        header.property("Fuzz:Object"),
        Some(printable(object).as_str())
    );
    assert_reparse_equals(&header);
}

/// Arbitrary bytes: almost all fail the signature check, so this guards the preamble path.
/// Zero random iterations on a PR; see the module comment.
#[test]
fn fuzz_parse() {
    bolero::check!()
        .with_type::<Vec<u8>>()
        .with_iterations(0)
        .for_each(|bytes| assert_reparse_equal(bytes));
}

/// Arbitrary text behind a valid preamble: reaches the XML and keyword/property extraction.
#[test]
fn fuzz_parse_xml_body() {
    bolero::check!()
        .with_type::<String>()
        .with_iterations(0)
        .for_each(|xml| assert_reparse_equal(&wrap_container(xml)));
}

/// Valid XML with known keyword and property values: parsing must succeed and extract exactly
/// those values (an always-`Err` or always-empty parser fails here), then reparse equal.
#[test]
fn fuzz_parse_known_fields() {
    bolero::check!()
        .with_type::<(i64, String, String)>()
        .with_iterations(0)
        .for_each(|(gain, object, comment)| assert_known_fields(*gain, object, comment));
}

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
