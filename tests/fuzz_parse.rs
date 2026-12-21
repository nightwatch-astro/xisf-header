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
        let out = header.to_header_bytes(&StructuralHints::default());
        assert_eq!(Header::parse(&out).unwrap(), header);
    }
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
