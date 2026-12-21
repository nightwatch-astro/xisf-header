// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fuzz harnesses. `cargo test` replays fixed inputs and never draws random ones: Bolero seeds its
//! random runs from the OS, so the `check!` harnesses run zero random iterations. A pull request
//! does not run this binary at all. Explore with `cargo bolero test fuzz_parse`, or with
//! `BOLERO_RANDOM_ITERATIONS=<n> cargo test` (stress only, never on PRs). The fixed replays that
//! pull requests do run are in tests/replay_parse.rs.

mod common;

use common::{assert_known_fields, assert_reparse_equal, wrap_container};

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
