// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Integration tests for controlled value formatting through a full
//! write → parse cycle.

use xisf_header::{Header, Literal, StructuralHints};

fn round_trip(h: &Header) -> Header {
    Header::parse(&h.to_header_bytes(&StructuralHints::default())).unwrap()
}

#[test]
fn literal_escape_hatch_is_emitted_verbatim() {
    let mut h = Header::new();
    h.set("VENDOR", Literal("0x1F".to_owned())).unwrap();
    let parsed = round_trip(&h);
    assert_eq!(parsed.get_str("VENDOR").unwrap(), Some("0x1F"));
    // A literal is not a string value: no quote layer appears in the XML.
    let bytes = h.to_header_bytes(&StructuralHints::default());
    let xml = std::str::from_utf8(&bytes[16..]).unwrap();
    assert!(xml.contains(r#"value="0x1F""#));
}
