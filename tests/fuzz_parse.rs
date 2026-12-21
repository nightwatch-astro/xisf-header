// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fuzz harnesses. `cargo test` replays a bounded run; `cargo bolero test fuzz_parse` fuzzes.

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

/// Arbitrary bytes: almost all fail the signature check, so this guards the preamble path.
#[test]
fn fuzz_parse() {
    bolero::check!()
        .with_type::<Vec<u8>>()
        .with_iterations(128)
        .for_each(|bytes| assert_reparse_equal(bytes));
}

/// Arbitrary text behind a valid preamble: reaches the XML and keyword/property extraction.
#[test]
fn fuzz_parse_xml_body() {
    bolero::check!()
        .with_type::<String>()
        .with_iterations(128)
        .for_each(|xml| assert_reparse_equal(&wrap_container(xml)));
}

/// Valid XML with known keyword and property values: parsing must succeed and extract exactly
/// those values (an always-`Err` or always-empty parser fails here), then reparse equal.
#[test]
fn fuzz_parse_known_fields() {
    bolero::check!()
        .with_type::<(i64, String, String)>()
        .with_iterations(128)
        .for_each(|(gain, object, comment)| {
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
            assert_eq!(header.get_i64("GAIN").unwrap(), Some(*gain));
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
        });
}
